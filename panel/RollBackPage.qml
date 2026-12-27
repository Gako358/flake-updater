pragma ComponentBehavior: Bound
import QtQuick
import "Logic.js" as Logic

Column {
    id: root

    property var choices: []
    property int maxListHeight: 240
    readonly property bool hovered: hoverHandler.hovered

    signal chosen(string action)

    Theme { id: theme }

    spacing: theme.spacingSmall

    // Guarded so a status tick with unchanged choices does not rebuild the
    // list and drop focus or the scroll position.
    property var choicesModel: []
    onChoicesChanged: {
        var next = root.choices || []
        if (JSON.stringify(next) !== JSON.stringify(root.choicesModel)) {
            root.choicesModel = next
        }
    }

    Text {
        width: root.width
        text: "Choose the generation to restore."
        textFormat: Text.PlainText
        color: theme.textPrimary
        font.pixelSize: theme.fontSizeNormal
        wrapMode: Text.WordWrap
    }

    Flickable {
        id: flickable
        width: root.width
        height: Math.min(root.maxListHeight, contentHeight)
        contentHeight: list.implicitHeight
        clip: true

        HoverHandler {
            id: hoverHandler
        }

        Column {
            id: list
            width: flickable.width
            // Room for the focus outline, which is drawn outside a button.
            padding: 2
            spacing: theme.spacingSmall

            Repeater {
                model: root.choicesModel
                delegate: ActionButton {
                    id: choiceButton
                    required property var modelData
                    readonly property string line: Logic.choiceLine(modelData)
                    width: list.width - 2 * list.padding
                    label: "Generation " + modelData.generation + (line.length > 0 ? " \u00b7 " + line : "")
                    tooltip: modelData.tooltip || ""
                    onActivated: root.chosen(modelData.action)
                    onActiveFocusChanged: {
                        if (!activeFocus) return
                        if (y < flickable.contentY) flickable.contentY = y - list.padding
                        else if (y + height > flickable.contentY + flickable.height)
                            flickable.contentY = y + height + list.padding - flickable.height
                    }
                }
            }
        }
    }
}
