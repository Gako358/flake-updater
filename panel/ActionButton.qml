import QtQuick

Item {
    id: root

    property string label: ""
    property string styleName: "normal"
    property string tooltip: ""
    property string unavailableReason: ""

    signal activated()

    Theme { id: theme }

    readonly property string effectiveReason: root.enabled ? "" : root.unavailableReason
    Accessible.description: root.tooltip.length === 0 ? ""
        : root.effectiveReason.length > 0 ? root.tooltip + "\n" + root.effectiveReason
        : root.tooltip

    readonly property bool isPrimary: root.styleName === "primary"
    readonly property bool isDestructive: root.styleName === "destructive"
    readonly property bool isQuiet: root.styleName === "quiet"

    readonly property color baseColor: isPrimary ? theme.accentPrimary
        : isDestructive ? theme.accentDestructive
        : isQuiet ? "transparent"
        : theme.accentNormal
    readonly property color hoverColor: isPrimary ? theme.accentHover
        : isDestructive ? theme.destructiveHover
        : theme.controlHover
    readonly property color pressedColor: isPrimary ? theme.accentPressed
        : isDestructive ? theme.destructiveHover
        : theme.controlPressed
    readonly property color labelColor: (isPrimary || isDestructive) ? theme.textOnAccent
        : isQuiet ? theme.textSecondary
        : theme.textPrimary

    implicitWidth: Math.max(72, labelText.implicitWidth + 2 * theme.spacingMedium)
    implicitHeight: 36
    opacity: enabled ? 1 : 0.5
    activeFocusOnTab: enabled

    Accessible.role: Accessible.Button
    Accessible.name: root.label

    Rectangle {
        anchors.fill: parent
        radius: theme.radius
        color: mouseArea.pressed ? root.pressedColor
             : mouseArea.containsMouse ? root.hoverColor
             : root.baseColor
    }

    Rectangle {
        anchors.fill: parent
        anchors.margins: -2
        radius: theme.radius + 2
        color: "transparent"
        border.width: root.activeFocus ? 2 : 0
        border.color: theme.focusOutline
    }

    Text {
        id: labelText
        anchors.centerIn: parent
        text: root.label
        textFormat: Text.PlainText
        color: root.labelColor
        font.pixelSize: theme.fontSizeNormal
    }

    MouseArea {
        id: mouseArea
        anchors.fill: parent
        hoverEnabled: true
        cursorShape: Qt.PointingHandCursor
        onClicked: {
            tooltipBubble.dismiss()
            root.activated()
        }
    }

    HoverHandler {
        id: hoverHandler
        onHoveredChanged: if (hoverHandler.hovered) tooltipBubble.rearm()
    }

    Tooltip {
        id: tooltipBubble
        text: root.tooltip
        reason: root.effectiveReason
        active: hoverHandler.hovered || root.activeFocus
    }

    Keys.onReturnPressed: {
        tooltipBubble.dismiss()
        root.activated()
    }
    Keys.onSpacePressed: {
        tooltipBubble.dismiss()
        root.activated()
    }
}
