import QtQuick

Item {
    id: root

    property string tone: "accent"
    property string icon: ""
    property int size: 40

    Theme { id: theme }

    implicitWidth: size
    implicitHeight: size

    // "busy" has no dedicated tint in the palette; it reuses the accent colours,
    // since a spinning ring is an active/informational state like "available".
    readonly property color tintColor: tone === "success" ? theme.successTint
        : tone === "warning" ? theme.warningTint
        : tone === "error" ? theme.errorTint
        : theme.accentTint
    readonly property color iconColor: tone === "success" ? theme.successText
        : tone === "warning" ? theme.warningText
        : tone === "error" ? theme.errorText
        : theme.accentText

    readonly property bool spinning: root.icon === "ring"
    property int rotationStep: 0

    Rectangle {
        anchors.fill: parent
        radius: width / 2
        color: root.tintColor
    }

    Icon {
        anchors.centerIn: parent
        name: root.icon
        color: root.iconColor
        size: Math.round(root.size * 22 / 40)
        // Only the ring turns; rotationStep must not leak onto the next icon
        // after a tone change stops the timer mid-turn.
        rotation: root.spinning ? root.rotationStep : 0
    }

    Timer {
        interval: 80
        repeat: true
        running: root.spinning && !theme.reducedMotion
        onTriggered: root.rotationStep = (root.rotationStep + 30) % 360
    }
}
