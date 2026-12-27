pragma ComponentBehavior: Bound
import QtQuick

Item {
    id: root

    property var setup: null
    signal choose(string path, string configuration)

    Theme { id: theme }

    readonly property var choicesList: setup && setup.choices ? setup.choices : []
    readonly property var input: setup ? setup.input : null
    readonly property bool busy: setup ? setup.busy === true : false

    property string typedPath: ""
    property bool hadSetup: false

    visible: setup !== null
    implicitWidth: column.implicitWidth
    implicitHeight: column.implicitHeight

    onSetupChanged: {
        if (root.hadSetup && setup === null) root.typedPath = ""
        root.hadSetup = setup !== null
    }

    Column {
        id: column
        width: parent.width
        spacing: theme.spacingSmall

        Repeater {
            model: root.choicesList
            delegate: ActionButton {
                required property var modelData
                width: column.width
                label: modelData.label
                styleName: "normal"
                enabled: !root.busy
                tooltip: modelData.tooltip || ""
                unavailableReason: root.busy ? "Unavailable while the folder search or check is running." : ""
                onActivated: root.choose(modelData.path, modelData.configuration)
            }
        }

        Column {
            visible: root.input !== null
            width: column.width
            spacing: theme.spacingSmall

            Text {
                text: root.input ? root.input.label : ""
                textFormat: Text.PlainText
                color: theme.textPrimary
                font.pixelSize: theme.fontSizeNormal
            }

            Rectangle {
                width: column.width
                height: 32
                radius: theme.radius
                color: theme.background
                border.width: 1
                border.color: pathField.activeFocus ? theme.focusOutline : theme.inputBorder

                TextInput {
                    id: pathField
                    anchors.fill: parent
                    anchors.margins: theme.spacingSmall
                    verticalAlignment: TextInput.AlignVCenter
                    color: theme.textPrimary
                    font.pixelSize: theme.fontSizeNormal
                    enabled: !root.busy
                    activeFocusOnTab: true
                    text: root.typedPath
                    onTextChanged: root.typedPath = text

                    Accessible.role: Accessible.EditableText
                    Accessible.name: root.input ? root.input.label : ""

                    Keys.onReturnPressed: if (!root.busy && root.typedPath.length > 0) root.choose(root.typedPath, "")
                }
            }

            ActionButton {
                width: column.width
                label: root.input ? root.input.submit : ""
                styleName: "primary"
                enabled: !root.busy && root.typedPath.length > 0
                tooltip: root.input ? (root.input.submit_tooltip || "") : ""
                unavailableReason: root.busy
                    ? "Unavailable while the folder search or check is running."
                    : (root.typedPath.length === 0 ? "Unavailable until you enter a folder." : "")
                onActivated: root.choose(root.typedPath, "")
            }
        }
    }
}
