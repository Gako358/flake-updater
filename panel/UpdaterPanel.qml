pragma ComponentBehavior: Bound
import QtQuick
import Quickshell

FloatingWindow {
    id: root

    property var status: null
    property bool showingSummary: false

    Theme { id: theme }

    readonly property bool opened: status !== null && status.popup === "show"
    readonly property var view: status ? status.view : null
    readonly property bool awaitingPassword: status !== null && status.awaiting_password === true

    title: "Flake Updater"
    visible: root.opened && !root.awaitingPassword
    color: "transparent"

    implicitWidth: card.width
    implicitHeight: card.implicitHeight
    // Equal sizes make tiling compositors float the window.
    minimumSize: Qt.size(card.width, card.implicitHeight)
    maximumSize: minimumSize

    onClosed: if (root.opened && !root.awaitingPassword) root.invoke("hide")

    onOpenedChanged: if (!opened) {
        root.showingSummary = false
    }

    property var buttonsModel: []

    onViewChanged: {
        var next = root.view ? root.view.buttons : []
        if (JSON.stringify(next) !== JSON.stringify(root.buttonsModel)) {
            root.buttonsModel = next
        }
    }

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

    function buttonAction(button) {
        if (button.action === "update" && cleanupControls.visible && cleanupControls.checked) {
            return "update-clean-" + cleanupControls.selectedKeep
        }
        return button.action
    }

    function formatSize(bytes) {
        var units = ["B", "KiB", "MiB", "GiB", "TiB"]
        var value = bytes
        var unit = 0
        while (value >= 1024 && unit < units.length - 1) {
            value /= 1024
            unit += 1
        }
        return (unit === 0 ? value.toFixed(0) : value.toFixed(1)) + " " + units[unit]
    }

    function sizeLine(summary) {
        if (!summary || !summary.closure) return "Package sizes are unknown."
        return root.formatSize(summary.closure.old_size) + " -> " + root.formatSize(summary.closure.new_size)
    }

    function packageLine(change) {
        if (change.kind === "added") return change.name + " added (" + change.new.join(", ") + ")"
        if (change.kind === "removed") return change.name + " removed (" + change.old.join(", ") + ")"
        return change.name + " " + change.old.join(", ") + " -> " + change.new.join(", ")
    }

    function commitLine(commit) {
        var short = commit.id.substring(0, Math.min(7, commit.id.length))
        return short + " " + commit.subject
    }

    function cleanupLine(result) {
        var word = result.removed === 1 ? "generation" : "generations"
        if (result.freed) return "Removed " + result.removed + " " + word + ", freed " + result.freed + "."
        return "Removed " + result.removed + " " + word + "."
    }

    Rectangle {
        id: card
        width: 360
        color: theme.cardBackground
        radius: theme.radius
        border.width: 1
        border.color: theme.border
        implicitHeight: content.implicitHeight + 2 * theme.spacingLarge
        focus: true

        Keys.onEscapePressed: root.invoke("hide")

        Column {
            id: content
            anchors.fill: parent
            anchors.margins: theme.spacingLarge
            spacing: theme.spacingMedium

            Item {
                width: content.width
                height: Math.max(titleText.implicitHeight, closeButton.height)

                Text {
                    id: titleText
                    anchors.left: parent.left
                    anchors.right: closeButton.left
                    anchors.rightMargin: theme.spacingSmall
                    anchors.verticalCenter: parent.verticalCenter
                    text: root.view ? root.view.title : ""
                    textFormat: Text.PlainText
                    color: theme.textPrimary
                    font.pixelSize: theme.fontSizeTitle
                    font.bold: true
                    wrapMode: Text.WordWrap
                }

                ActionButton {
                    id: closeButton
                    width: 28
                    height: 28
                    label: "\u00d7"
                    Accessible.name: "Close"
                    anchors.right: parent.right
                    anchors.top: parent.top
                    onActivated: root.invoke("hide")
                }
            }

            Text {
                visible: text.length > 0
                text: root.view ? root.view.message : ""
                textFormat: Text.PlainText
                color: theme.textPrimary
                font.pixelSize: theme.fontSizeNormal
                wrapMode: Text.WordWrap
                width: content.width
            }

            Column {
                width: content.width
                spacing: theme.spacingSmall / 2
                visible: root.view !== null && root.view.details.length > 0

                Repeater {
                    model: root.view ? root.view.details : []
                    delegate: Text {
                        required property string modelData
                        text: modelData
                        textFormat: Text.PlainText
                        color: theme.textSecondary
                        font.pixelSize: theme.fontSizeSmall
                        wrapMode: Text.WordWrap
                        width: content.width
                    }
                }
            }

            Rectangle {
                width: content.width
                height: 6
                radius: 3
                color: theme.border
                visible: root.view !== null && root.view.progress !== null

                Rectangle {
                    width: parent.width * ((root.view && root.view.progress) ? root.view.progress.percent / 100 : 0)
                    height: parent.height
                    radius: parent.radius
                    color: theme.accentPrimary
                }
            }

            Text {
                visible: root.view !== null && root.view.progress !== null
                text: (root.view && root.view.progress) ? root.view.progress.text : ""
                textFormat: Text.PlainText
                color: theme.textSecondary
                font.pixelSize: theme.fontSizeSmall
                wrapMode: Text.WordWrap
                width: content.width
            }

            SetupPage {
                width: content.width
                setup: (root.status && root.status.setup) ? root.status.setup : null
                onChoose: (path, configuration) => root.choose(path, configuration)
            }

            CleanupControls {
                id: cleanupControls
                width: content.width
                cleanup: (root.status && root.status.cleanup) ? root.status.cleanup : null
                phase: root.status ? root.status.phase : ""
                popup: root.status ? root.status.popup : "none"
            }

            Flow {
                width: content.width
                spacing: theme.spacingSmall

                Repeater {
                    model: root.buttonsModel
                    delegate: ActionButton {
                        required property var modelData
                        label: modelData.label
                        styleName: modelData.style
                        onActivated: root.invoke(root.buttonAction(modelData))
                    }
                }

                ActionButton {
                    visible: root.status !== null && root.status.phase === "done" && root.status.summary !== null
                    label: "Show summary"
                    styleName: "normal"
                    onActivated: root.showingSummary = !root.showingSummary
                }
            }

            Column {
                width: content.width
                spacing: theme.spacingSmall / 2
                visible: root.showingSummary && root.status !== null && root.status.summary !== null

                Text {
                    text: (root.showingSummary && root.status && root.status.summary) ? root.sizeLine(root.status.summary) : ""
                    textFormat: Text.PlainText
                    color: theme.textSecondary
                    font.pixelSize: theme.fontSizeSmall
                    wrapMode: Text.WordWrap
                    width: content.width
                }

                Repeater {
                    model: (root.showingSummary && root.status && root.status.summary && root.status.summary.closure) ? root.status.summary.closure.packages : []
                    delegate: Text {
                        required property var modelData
                        text: root.packageLine(modelData)
                        textFormat: Text.PlainText
                        color: theme.textSecondary
                        font.pixelSize: theme.fontSizeSmall
                        wrapMode: Text.WordWrap
                        width: content.width
                    }
                }

                Repeater {
                    model: (root.showingSummary && root.status && root.status.summary) ? root.status.summary.commits : []
                    delegate: Text {
                        required property var modelData
                        text: root.commitLine(modelData)
                        textFormat: Text.PlainText
                        color: theme.textSecondary
                        font.pixelSize: theme.fontSizeSmall
                        wrapMode: Text.WordWrap
                        width: content.width
                    }
                }

                Repeater {
                    model: (root.showingSummary && root.status && root.status.summary) ? root.status.summary.failed_units : []
                    delegate: Text {
                        required property string modelData
                        text: modelData
                        textFormat: Text.PlainText
                        color: theme.errorText
                        font.pixelSize: theme.fontSizeSmall
                        wrapMode: Text.WordWrap
                        width: content.width
                    }
                }

                Text {
                    visible: root.showingSummary && root.status !== null && root.status.summary !== null && root.status.summary.cleanup !== null
                    text: (root.showingSummary && root.status && root.status.summary && root.status.summary.cleanup) ? root.cleanupLine(root.status.summary.cleanup) : ""
                    textFormat: Text.PlainText
                    color: theme.textSecondary
                    font.pixelSize: theme.fontSizeSmall
                    wrapMode: Text.WordWrap
                    width: content.width
                }
            }
        }

        DragHandler {
            target: null
            onActiveChanged: if (active) root.startSystemMove()
        }
    }
}
