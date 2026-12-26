pragma ComponentBehavior: Bound
import QtQuick
import "Logic.js" as Logic

Item {
    id: root

    property var entries: null
    property bool failed: false
    readonly property bool hovered: hoverHandler.hovered

    implicitHeight: 320

    Theme { id: theme }

    property var expandedIds: ({})

    function toggleExpanded(id) {
        var next = Object.assign({}, root.expandedIds)
        next[id] = !next[id]
        root.expandedIds = next
    }

    function toggleCurrent() {
        if (!root.entries || list.currentIndex < 0 || list.currentIndex >= root.entries.length) return
        root.toggleExpanded(root.entries[list.currentIndex].id)
    }

    onEntriesChanged: list.currentIndex = root.entries && root.entries.length > 0 ? 0 : -1

    Text {
        anchors.centerIn: parent
        visible: root.failed
        text: "The history could not be read."
        textFormat: Text.PlainText
        color: theme.errorText
        font.pixelSize: theme.fontSizeNormal
    }

    Text {
        anchors.centerIn: parent
        visible: !root.failed && root.entries === null
        text: "Reading the history."
        textFormat: Text.PlainText
        color: theme.textSecondary
        font.pixelSize: theme.fontSizeNormal
    }

    Text {
        anchors.centerIn: parent
        visible: !root.failed && root.entries !== null && root.entries.length === 0
        text: "No updates have been installed yet."
        textFormat: Text.PlainText
        color: theme.textSecondary
        font.pixelSize: theme.fontSizeNormal
    }

    ListView {
        id: list
        anchors.fill: parent
        clip: true
        visible: !root.failed && root.entries !== null && root.entries.length > 0
        model: root.entries || []
        spacing: theme.spacingSmall
        currentIndex: -1
        activeFocusOnTab: true

        Accessible.role: Accessible.List

        onCurrentIndexChanged: if (currentIndex >= 0) list.positionViewAtIndex(currentIndex, ListView.Contain)

        Keys.onUpPressed: list.decrementCurrentIndex()
        Keys.onDownPressed: list.incrementCurrentIndex()
        Keys.onReturnPressed: root.toggleCurrent()
        Keys.onSpacePressed: root.toggleCurrent()
        Keys.onPressed: event => {
            if (event.key === Qt.Key_Home) {
                list.currentIndex = 0
                event.accepted = true
            } else if (event.key === Qt.Key_End) {
                list.currentIndex = list.count - 1
                event.accepted = true
            }
        }

        HoverHandler {
            id: hoverHandler
        }

        delegate: Column {
            id: rowItem
            required property var modelData
            required property int index
            width: list.width
            spacing: theme.spacingTiny

            readonly property var badgeInfo: Logic.historyBadge(rowItem.modelData)
            readonly property bool expanded: root.expandedIds[rowItem.modelData.id] === true
            readonly property bool current: rowItem.ListView.isCurrentItem && list.activeFocus

            Item {
                id: rowHeader
                width: rowItem.width
                height: Math.max(badge.height, textColumn.implicitHeight)

                Accessible.role: Accessible.Button
                Accessible.name: Logic.historyTitle(rowItem.modelData) + ". " + Logic.historyLine(rowItem.modelData)

                Rectangle {
                    anchors.fill: parent
                    anchors.margins: -2
                    radius: theme.radius
                    color: "transparent"
                    border.width: rowItem.current ? 2 : 0
                    border.color: theme.focusOutline
                }

                ToneBadge {
                    id: badge
                    anchors.left: parent.left
                    anchors.verticalCenter: parent.verticalCenter
                    tone: rowItem.badgeInfo.tone
                    icon: rowItem.badgeInfo.icon
                }

                Column {
                    id: textColumn
                    anchors.left: badge.right
                    anchors.leftMargin: theme.spacingSmall
                    anchors.right: parent.right
                    anchors.verticalCenter: badge.verticalCenter
                    spacing: 0

                    Text {
                        width: textColumn.width
                        text: Logic.historyTitle(rowItem.modelData)
                        textFormat: Text.PlainText
                        color: theme.textPrimary
                        font.pixelSize: theme.fontSizeNormal
                        elide: Text.ElideRight
                    }

                    Text {
                        width: textColumn.width
                        text: Logic.historyLine(rowItem.modelData)
                        textFormat: Text.PlainText
                        color: theme.textSecondary
                        font.pixelSize: theme.fontSizeSmall
                        elide: Text.ElideRight
                    }
                }

                MouseArea {
                    anchors.fill: parent
                    onClicked: {
                        list.currentIndex = rowItem.index
                        root.toggleExpanded(rowItem.modelData.id)
                    }
                }
            }

            Column {
                id: detailsColumn
                x: badge.width + theme.spacingSmall
                width: rowItem.width - badge.width - theme.spacingSmall
                visible: rowItem.expanded
                spacing: theme.spacingTiny

                Repeater {
                    // Only the open row pays for its detail text items.
                    model: rowItem.expanded ? Logic.historyDetails(rowItem.modelData) : []
                    delegate: Text {
                        required property string modelData
                        text: modelData
                        textFormat: Text.PlainText
                        color: theme.textSecondary
                        font.pixelSize: theme.fontSizeSmall
                        wrapMode: Text.WordWrap
                        width: detailsColumn.width
                    }
                }
            }
        }
    }
}
