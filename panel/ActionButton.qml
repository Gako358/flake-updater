import QtQuick

Item {
    id: root

    property string label: ""
    property string styleName: "normal"

    signal activated()

    Theme { id: theme }

    implicitWidth: Math.max(72, labelText.implicitWidth + 2 * theme.spacingMedium)
    implicitHeight: 32
    opacity: enabled ? 1 : 0.5
    activeFocusOnTab: enabled

    Accessible.role: Accessible.Button
    Accessible.name: root.label

    Rectangle {
        anchors.fill: parent
        radius: theme.radius
        color: root.styleName === "primary" ? theme.accentPrimary
             : root.styleName === "destructive" ? theme.accentDestructive
             : theme.accentNormal
        border.width: root.activeFocus ? 2 : 0
        border.color: theme.focusOutline
    }

    Text {
        id: labelText
        anchors.centerIn: parent
        text: root.label
        textFormat: Text.PlainText
        color: theme.textPrimary
        font.pixelSize: theme.fontSizeNormal
    }

    MouseArea {
        anchors.fill: parent
        cursorShape: Qt.PointingHandCursor
        onClicked: root.activated()
    }

    Keys.onReturnPressed: root.activated()
    Keys.onSpacePressed: root.activated()
}
