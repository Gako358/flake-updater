pragma ComponentBehavior: Bound
import QtQuick
import "Logic.js" as Logic

Column {
    id: root

    property var buttons: []
    property string phase: ""
    property bool showSummaryButton: false

    signal activated(string action)
    signal summaryToggled()

    Theme { id: theme }

    spacing: theme.spacingSmall

    // Guarded so a status tick with unchanged buttons does not rebuild the
    // Repeater models below and drop focus or pressed state.
    property var buttonsModel: []
    onButtonsChanged: {
        var next = root.buttons || []
        if (JSON.stringify(next) !== JSON.stringify(root.buttonsModel)) {
            root.buttonsModel = next
        }
    }

    readonly property var groups: Logic.groups(root.buttonsModel, root.phase)
    readonly property var mainButtons: root.showSummaryButton
        ? root.groups.main.concat([{ label: "Show summary", action: "__show_summary__", style: "normal", tooltip: "Shows or hides the details of this change." }])
        : root.groups.main

    ActionButton {
        visible: root.groups.primary !== null
        width: root.width
        label: root.groups.primary ? root.groups.primary.label : ""
        styleName: "primary"
        tooltip: root.groups.primary ? (root.groups.primary.tooltip || "") : ""
        onActivated: root.activated(root.groups.primary.action)
    }

    Repeater {
        id: measurer
        model: root.mainButtons
        delegate: Item {
            id: measureItem
            required property var modelData
            visible: false
            width: 0
            height: 0

            Text {
                id: measureText
                text: measureItem.modelData.label
                textFormat: Text.PlainText
                font.pixelSize: theme.fontSizeNormal
            }

            readonly property real buttonWidth: Math.max(72, measureText.implicitWidth + 2 * theme.spacingMedium)
        }
    }

    readonly property bool mainTwoPerRow: {
        if (root.mainButtons.length === 0) return true
        var avail = (root.width - theme.spacingSmall) / 2
        for (var i = 0; i < measurer.count; i++) {
            var item = measurer.itemAt(i)
            if (item && item.buttonWidth > avail) return false
        }
        return true
    }

    Grid {
        width: root.width
        visible: root.mainButtons.length > 0
        columns: root.mainTwoPerRow ? 2 : 1
        columnSpacing: theme.spacingSmall
        rowSpacing: theme.spacingSmall

        Repeater {
            model: root.mainButtons
            delegate: ActionButton {
                required property var modelData
                width: root.mainTwoPerRow ? (root.width - theme.spacingSmall) / 2 : root.width
                label: modelData.label
                styleName: modelData.style || "normal"
                tooltip: modelData.tooltip || ""
                onActivated: modelData.action === "__show_summary__"
                    ? root.summaryToggled()
                    : root.activated(modelData.action)
            }
        }
    }

    Column {
        width: root.width
        visible: root.groups.later.length > 0
        spacing: theme.spacingTiny

        Text {
            text: "Later"
            textFormat: Text.PlainText
            color: theme.textSecondary
            font.pixelSize: theme.fontSizeLabel
            font.weight: Font.DemiBold
        }

        Row {
            width: parent.width
            spacing: theme.spacingSmall

            Repeater {
                model: root.groups.later
                delegate: ActionButton {
                    id: laterButton
                    required property var modelData
                    width: (laterButton.parent.width - (root.groups.later.length - 1) * theme.spacingSmall) / root.groups.later.length
                    label: modelData.label
                    styleName: "normal"
                    tooltip: modelData.tooltip || ""
                    onActivated: root.activated(modelData.action)
                }
            }
        }
    }

    Column {
        width: root.width
        visible: root.groups.local.length > 0
        spacing: theme.spacingTiny

        Text {
            text: "Local changes"
            textFormat: Text.PlainText
            color: theme.textSecondary
            font.pixelSize: theme.fontSizeLabel
            font.weight: Font.DemiBold
        }

        Row {
            width: parent.width
            spacing: theme.spacingSmall

            Repeater {
                model: root.groups.local
                delegate: ActionButton {
                    id: localButton
                    required property var modelData
                    width: (localButton.parent.width - (root.groups.local.length - 1) * theme.spacingSmall) / root.groups.local.length
                    label: modelData.label
                    styleName: "normal"
                    tooltip: modelData.tooltip || ""
                    onActivated: root.activated(modelData.action)
                }
            }
        }
    }

    Row {
        visible: root.groups.footer.length > 0
        anchors.horizontalCenter: root.horizontalCenter
        spacing: theme.spacingSmall

        Repeater {
            model: root.groups.footer
            delegate: ActionButton {
                required property var modelData
                label: modelData.label
                styleName: "quiet"
                tooltip: modelData.tooltip || ""
                onActivated: root.activated(modelData.action)
            }
        }
    }
}
