import QtQuick

Column {
    id: root

    property int percent: 0
    property string text: ""

    Theme { id: theme }

    spacing: theme.spacingSmall / 2

    Rectangle {
        width: root.width
        height: 8
        radius: height / 2
        color: theme.border

        Rectangle {
            height: parent.height
            radius: parent.radius
            color: theme.accentPrimary
            width: parent.width * Math.max(0, Math.min(100, root.percent)) / 100

            Behavior on width {
                enabled: !theme.reducedMotion
                NumberAnimation { duration: 150 }
            }
        }
    }

    Text {
        width: root.width
        visible: root.text.length > 0
        text: root.text
        textFormat: Text.PlainText
        color: theme.textSecondary
        font.pixelSize: theme.fontSizeSmall
        wrapMode: Text.WordWrap
    }
}
