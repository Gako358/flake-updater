import QtQuick
import Quickshell
import Quickshell.Io

ShellRoot {
    id: root

    settings.watchFiles: false

    property var status: null

    Process {
        id: watcher
        command: ["flake-updater", "watch", "--json"]
        running: true

        stdout: SplitParser {
            onRead: data => {
                var parsed
                try {
                    parsed = JSON.parse(data)
                } catch (e) {
                    return
                }
                if (!parsed || parsed.schema !== 1) return
                root.status = parsed
            }
        }

        onExited: restartTimer.start()
    }

    Timer {
        id: restartTimer
        interval: 5000
        onTriggered: watcher.running = true
    }

    UpdaterPanel {
        status: root.status
    }

    Loader {
        active: root.status !== null && root.status.password_agent === true
        sourceComponent: passwordPromptComponent
    }

    Component {
        id: passwordPromptComponent
        PasswordPrompt {}
    }
}
