pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Window
import Quickshell
import Quickshell.Io

FloatingWindow {
    id: root

    property var status: null

    readonly property bool opened: status !== null && status.popup === "show"
    readonly property bool awaitingPassword: status !== null && status.awaiting_password === true

    property var historyEntries: null
    property bool historyFailed: false

    title: "Flake Updater"
    visible: root.opened && !root.awaitingPassword
    color: "transparent"

    implicitWidth: card.width
    implicitHeight: card.implicitHeight
    // Equal sizes make tiling compositors float the window.
    minimumSize: Qt.size(card.width, card.implicitHeight)
    maximumSize: minimumSize

    onClosed: if (root.opened && !root.awaitingPassword) root.invoke("hide")

    function invoke(action) {
        Quickshell.execDetached(["flake-updater", "invoke", action])
    }

    function choose(path, configuration) {
        if (configuration && configuration.length > 0) {
            Quickshell.execDetached(["flake-updater", "setup", "--configuration", configuration, "--", path])
        } else {
            Quickshell.execDetached(["flake-updater", "setup", "--", path])
        }
    }

    // A History click never kills an in-flight request: Quickshell's Process
    // only reports its exit asynchronously, so toggling running on the same
    // object to restart it would let a stale exit from the old run arrive
    // after the new run's reset and wrongly mark it failed. Instead, a click
    // while one is running only records that a fresh read is wanted once the
    // current one finishes, so at most one process is ever alive and every
    // exit/read signal belongs to the request currently reflected in state.
    property bool historyRequestPending: false

    function startHistory() {
        root.historyEntries = null
        root.historyFailed = false
        if (historyProcess.running) {
            root.historyRequestPending = true
            return
        }
        historyProcess.running = true
    }

    Process {
        id: historyProcess
        command: ["flake-updater", "history", "--json"]
        running: false

        stdout: SplitParser {
            onRead: data => {
                var parsed
                try {
                    parsed = JSON.parse(data)
                } catch (e) {
                    root.historyFailed = true
                    return
                }
                root.historyFailed = false
                // history --json is newest last; the page shows newest first.
                root.historyEntries = parsed.reverse()
            }
        }

        onExited: {
            if (root.historyEntries === null) root.historyFailed = true
            if (root.historyRequestPending) {
                root.historyRequestPending = false
                root.historyEntries = null
                root.historyFailed = false
                historyProcess.running = true
            }
        }
    }

    PanelCard {
        id: card

        status: root.status
        entries: root.historyEntries
        historyFailed: root.historyFailed
        maxListHeight: Screen.height > 0
            ? Math.max(104, Math.min(240, Screen.height - 600))
            : 240

        onInvoke: action => root.invoke(action)
        onChoose: (path, configuration) => root.choose(path, configuration)
        onHistoryRequested: root.startHistory()
    }

    DragHandler {
        target: null
        enabled: !card.scrollHovered
        onActiveChanged: if (active) root.startSystemMove()
    }
}
