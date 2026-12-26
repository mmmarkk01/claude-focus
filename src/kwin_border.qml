// Draws a border around a window, inside KWin. src/kwin.rs puts the imports before
// this, which differ between Plasma 5 and 6, and fills in the names with a dollar.
Window {
    readonly property bool isPlasma5: $IS_PLASMA_5
    readonly property int size: $WIDTH

    // The window that the border is for. It becomes null when that closes.
    property QtObject target: null
    readonly property var active: isPlasma5 ? workspace.activeClient : Workspace.activeWindow
    readonly property var frame: target ? target.frameGeometry : Qt.rect(0, 0, 0, 0)
    // The part of the screen for windows. `frame` is in here because the window can
    // move to another screen.
    readonly property var area: target && frame ? areaOf(target) : frame
    // On a side without room for it, it goes just inside the window.
    readonly property int left: frame.x - area.x < size ? 0 : size
    readonly property int top: frame.y - area.y < size ? 0 : size
    readonly property int right: area.x + area.width - frame.x - frame.width < size ? 0 : size
    readonly property int bottom: area.y + area.height - frame.y - frame.height < size ? 0 : size

    function areaOf(w) {
        return (isPlasma5 ? workspace : Workspace).clientArea(KWin.MaximizeArea, w);
    }

    function isOnThisDesktop(w) {
        if (isPlasma5)
            return w.onAllDesktops || w.desktop === workspace.currentDesktop;
        return w.onAllDesktops || w.desktops.includes(Workspace.currentDesktop);
    }

    // KWin shows this above all windows. So hide it when another one that the
    // user goes to is in front of the target.
    function isBehind(w) {
        if (!active || active === w || !active.normalWindow)
            return false;
        const other = active.frameGeometry;
        return other.x < frame.x + frame.width && frame.x < other.x + other.width &&
            other.y < frame.y + frame.height && frame.y < other.y + other.height;
    }

    // Clicks go through it: this is what KWin looks at.
    property bool outputOnly: true
    flags: Qt.FramelessWindowHint | Qt.WindowTransparentForInput | Qt.BypassWindowManagerHint
    color: "transparent"
    x: frame.x - left
    y: frame.y - top
    width: frame.width + left + right
    height: frame.height + top + bottom
    visible: true

    Rectangle {
        // Not the window itself: in Plasma 6 that stays away once it has been hidden.
        visible: Boolean(target) && !target.minimized && isOnThisDesktop(target) && !isBehind(target)
        anchors.fill: parent
        color: "transparent"
        border.width: size
        border.color: $COLOR
    }

    Timer {
        interval: $DURATION
        running: true
        onTriggered: unload.call()
    }

    DBusCall {
        id: unload
        service: "org.kde.KWin"
        path: "/Scripting"
        dbusInterface: "org.kde.kwin.Scripting"
        method: "unloadScript"
        arguments: [$SCRIPT]
    }

    Component.onCompleted: {
        const windows = isPlasma5 ? workspace.clientList() : Workspace.stackingOrder;
        target = Array.from(windows).find(w => String(w.internalId) === $WINDOW) || null;
    }
}
