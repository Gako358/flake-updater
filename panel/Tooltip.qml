import QtQuick
import "Logic.js" as Logic

Item {
    id: root

    property string text: ""
    property string reason: ""
    property bool active: false

    property bool dismissed: false
    property bool shown: false
    readonly property bool wanted: root.active && root.visible && root.text.length > 0 && !root.dismissed

    function dismiss() {
        root.dismissed = root.active
    }

    function rearm() {
        root.dismissed = false
        if (root.wanted && !root.shown) delay.restart()
    }

    function hide() {
        root.shown = false
    }

    onActiveChanged: if (!root.active) root.dismissed = false
    onEnabledChanged: root.dismissed = false
    onTextChanged: if (root.shown) Qt.callLater(bubble.place)
    onReasonChanged: if (root.shown) Qt.callLater(bubble.place)
    // A change of `wanted` starts the delay, so a tooltip replaced by
    // another one does not come back and replace it in turn; rearm()
    // covers the remaining case where the pointer re-enters a control
    // whose tooltip is still wanted but was hidden by another one.
    onWantedChanged: {
        root.shown = false
        if (root.wanted) delay.restart()
        else delay.stop()
    }
    onShownChanged: {
        if (root.shown) {
            Logic.claimTooltip(root)
            bubble.place()
        } else {
            Logic.releaseTooltip(root)
        }
    }
    Component.onDestruction: Logic.releaseTooltip(root)

    Theme { id: theme }

    Timer {
        id: delay
        interval: 500
        onTriggered: root.shown = true
    }

    Rectangle {
        id: bubble

        readonly property int gap: 6
        property int textWidth: 0

        parent: root.Window.contentItem
        z: 1000
        visible: root.shown
        opacity: root.shown ? 1 : 0
        width: bubble.textWidth + 2 * theme.spacingMedium
        height: Math.ceil(column.height) + 2 * theme.spacingSmall
        radius: theme.spacingSmall
        color: theme.surface
        border.width: 1
        border.color: theme.inputBorder

        Behavior on opacity {
            enabled: !theme.reducedMotion
            NumberAnimation { duration: 150 }
        }

        // The narrowest width that needs no extra line, which avoids a
        // last line of one or two words.
        function fit() {
            bubble.textWidth = Math.min(320, bubble.parent.width - 2 * theme.spacingSmall) - 2 * theme.spacingMedium
            var lines = message.lineCount + reasonText.lineCount
            while (bubble.textWidth > 40) {
                bubble.textWidth -= 4
                if (message.lineCount + reasonText.lineCount > lines) {
                    bubble.textWidth += 4
                    break
                }
            }
            column.forceLayout()
        }

        function place() {
            if (!root.parent || !bubble.parent) return
            bubble.fit()
            var origin = root.parent.mapToItem(bubble.parent, 0, 0)
            var x = origin.x + (root.parent.width - bubble.width) / 2
            var above = origin.y - bubble.gap - bubble.height
            var y = above >= theme.spacingTiny ? above : origin.y + root.parent.height + bubble.gap
            bubble.x = Math.round(Math.max(theme.spacingSmall, Math.min(x, bubble.parent.width - bubble.width - theme.spacingSmall)))
            bubble.y = Math.round(Math.max(theme.spacingTiny, Math.min(y, bubble.parent.height - bubble.height - theme.spacingTiny)))
        }

        Connections {
            target: bubble.parent
            enabled: root.shown
            function onWidthChanged() { bubble.place() }
            function onHeightChanged() { bubble.place() }
        }

        Column {
            id: column
            x: theme.spacingMedium
            y: theme.spacingSmall
            width: bubble.textWidth
            spacing: theme.spacingTiny

            Text {
                id: message
                width: column.width
                text: root.text
                textFormat: Text.PlainText
                color: theme.textPrimary
                font.pixelSize: theme.fontSizeSmall
                lineHeight: 1.15
                wrapMode: Text.WordWrap
            }

            Text {
                id: reasonText
                visible: root.reason.length > 0
                width: column.width
                text: root.reason
                textFormat: Text.PlainText
                color: theme.textSecondary
                font.pixelSize: theme.fontSizeSmall
                lineHeight: 1.15
                wrapMode: Text.WordWrap
            }
        }
    }
}
