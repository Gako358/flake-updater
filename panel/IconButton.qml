import QtQuick

Item {
    id: root

    property string name: ""
    property string icon: ""
    property string tooltip: ""
    property string unavailableReason: ""

    signal activated()

    Theme { id: theme }

    readonly property string effectiveReason: root.enabled ? "" : root.unavailableReason
    Accessible.description: root.tooltip.length === 0 ? ""
        : root.effectiveReason.length > 0 ? root.tooltip + "\n" + root.effectiveReason
        : root.tooltip

    implicitWidth: 32
    implicitHeight: 32
    opacity: enabled ? 1 : 0.5
    activeFocusOnTab: enabled

    Accessible.role: Accessible.Button
    Accessible.name: root.name

    Rectangle {
        anchors.fill: parent
        radius: theme.radius
        color: mouseArea.pressed ? theme.controlPressed
             : mouseArea.containsMouse ? theme.controlHover
             : "transparent"
    }

    Rectangle {
        anchors.fill: parent
        anchors.margins: -2
        radius: theme.radius + 2
        color: "transparent"
        border.width: root.activeFocus ? 2 : 0
        border.color: theme.focusOutline
    }

    Icon {
        anchors.centerIn: parent
        name: root.icon
        color: theme.textPrimary
        size: 20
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
