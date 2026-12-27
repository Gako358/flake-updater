import QtQuick
import Quickshell
import Quickshell.Wayland
import Quickshell.Services.Polkit

PanelWindow {
    id: root

    Theme { id: theme }

    PolkitAgent {
        id: agent
    }

    readonly property var flow: agent.flow

    visible: agent.isActive
    color: "transparent"

    WlrLayershell.layer: WlrLayer.Overlay
    WlrLayershell.namespace: "flake-updater"
    WlrLayershell.keyboardFocus: agent.isActive ? WlrKeyboardFocus.Exclusive : WlrKeyboardFocus.None

    anchors.top: true
    anchors.bottom: true
    anchors.left: true
    anchors.right: true

    onFlowChanged: passwordField.text = ""

    function submit() {
        if (!root.flow) return
        var value = passwordField.text
        passwordField.text = ""
        root.flow.submit(value)
    }

    function cancel() {
        passwordField.text = ""
        if (root.flow) root.flow.cancelAuthenticationRequest()
    }

    Rectangle {
        id: card
        anchors.centerIn: parent
        width: 360
        radius: theme.radiusCard
        color: theme.cardBackground
        border.width: 1
        border.color: theme.border
        implicitHeight: content.implicitHeight + 2 * theme.spacingLarge

        Column {
            id: content
            anchors.fill: parent
            anchors.margins: theme.spacingLarge
            spacing: theme.spacingMedium

            Text {
                text: root.flow ? root.flow.message : ""
                textFormat: Text.PlainText
                color: theme.textPrimary
                font.pixelSize: theme.fontSizeNormal
                wrapMode: Text.WordWrap
                width: content.width
            }

            Text {
                visible: root.flow !== null && root.flow.inputPrompt.length > 0
                text: root.flow ? root.flow.inputPrompt : ""
                textFormat: Text.PlainText
                color: theme.textSecondary
                font.pixelSize: theme.fontSizeSmall
                wrapMode: Text.WordWrap
                width: content.width
            }

            Text {
                visible: root.flow !== null && root.flow.failed
                text: "The password was not accepted."
                textFormat: Text.PlainText
                color: theme.errorText
                font.pixelSize: theme.fontSizeSmall
                wrapMode: Text.WordWrap
                width: content.width
            }

            Rectangle {
                width: content.width
                height: 32
                radius: theme.radius
                color: theme.background
                border.width: 1
                border.color: passwordField.activeFocus ? theme.focusOutline : theme.inputBorder

                TextInput {
                    id: passwordField
                    anchors.fill: parent
                    anchors.margins: theme.spacingSmall
                    verticalAlignment: TextInput.AlignVCenter
                    color: theme.textPrimary
                    font.pixelSize: theme.fontSizeNormal
                    echoMode: (root.flow !== null && root.flow.responseVisible) ? TextInput.Normal : TextInput.Password
                    activeFocusOnTab: true
                    focus: root.visible

                    Accessible.role: Accessible.EditableText
                    Accessible.name: root.flow ? root.flow.inputPrompt : ""

                    Keys.onReturnPressed: root.submit()
                }
            }

            Row {
                spacing: theme.spacingSmall

                ActionButton {
                    label: "OK"
                    styleName: "primary"
                    tooltip: "Confirms the action with the password you typed."
                    onActivated: root.submit()
                }

                ActionButton {
                    label: "Cancel"
                    styleName: "normal"
                    tooltip: "Cancels the password request. The action is not carried out."
                    onActivated: root.cancel()
                }
            }
        }
    }
}
