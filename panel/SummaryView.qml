pragma ComponentBehavior: Bound
import QtQuick
import "Logic.js" as Logic

Item {
    id: root

    property var summary: null
    property int maxListHeight: 240
    readonly property bool hovered: hoverHandler.hovered

    Theme { id: theme }

    readonly property var head: Logic.summaryHead(root.summary)
    readonly property var rows: Logic.summaryRows(root.summary)

    implicitWidth: parent ? parent.width : 0
    implicitHeight: column.implicitHeight

    HoverHandler {
        id: hoverHandler
    }

    Column {
        id: column
        width: root.width
        spacing: theme.spacingSmall

        Item {
            id: headRow
            width: column.width
            height: Math.max(countsText.implicitHeight, sizeText.implicitHeight)
            // Both are empty together (no closure, counts and size unknown); do
            // not reserve a blank line for them.
            visible: root.head.counts.length > 0 || root.head.size.length > 0

            Text {
                id: countsText
                anchors.left: parent.left
                anchors.right: sizeText.left
                anchors.rightMargin: theme.spacingSmall
                text: root.head.counts
                textFormat: Text.PlainText
                color: theme.textPrimary
                font.pixelSize: theme.fontSizeNormal
                elide: Text.ElideRight
            }

            Text {
                id: sizeText
                anchors.right: parent.right
                text: root.head.size
                textFormat: Text.PlainText
                color: theme.textPrimary
                font.pixelSize: theme.fontSizeNormal
            }
        }

        Text {
            width: column.width
            text: root.head.total
            textFormat: Text.PlainText
            color: theme.textSecondary
            font.pixelSize: theme.fontSizeSmall
            wrapMode: Text.WordWrap
        }

        Rectangle {
            id: listSurface
            width: column.width
            height: list.height + 2 * theme.spacingSmall
            visible: root.rows.length > 0
            radius: theme.radius
            color: theme.surface

            ListView {
                id: list
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: parent.top
                anchors.margins: theme.spacingSmall
                height: Math.min(contentHeight, root.maxListHeight)
                clip: true
                boundsBehavior: Flickable.StopAtBounds
                model: root.rows

                delegate: Item {
                id: rowItem
                required property var modelData

                width: list.width
                height: rowItem.modelData.type === "commit" ? 40 : 26

                Accessible.role: Accessible.ListItem
                Accessible.name: rowItem.modelData.full

                Text {
                    visible: rowItem.modelData.type === "header"
                    anchors.left: parent.left
                    anchors.verticalCenter: parent.verticalCenter
                    text: rowItem.modelData.left
                    textFormat: Text.PlainText
                    color: theme.textSecondary
                    font.pixelSize: theme.fontSizeLabel
                    font.weight: Font.DemiBold
                }

                Item {
                    visible: rowItem.modelData.type === "package"
                    anchors.fill: parent

                    Text {
                        id: packageName
                        anchors.left: parent.left
                        anchors.verticalCenter: parent.verticalCenter
                        width: parent.width * 0.45
                        text: rowItem.modelData.left
                        textFormat: Text.PlainText
                        color: theme.textPrimary
                        font.pixelSize: theme.fontSizeNormal
                        elide: Text.ElideRight
                    }

                    Text {
                        anchors.left: packageName.right
                        anchors.leftMargin: theme.spacingSmall
                        anchors.right: parent.right
                        anchors.verticalCenter: parent.verticalCenter
                        text: rowItem.modelData.right
                        textFormat: Text.PlainText
                        color: theme.textSecondary
                        font.pixelSize: theme.fontSizeNormal
                        elide: Text.ElideRight
                    }
                }

                Column {
                    visible: rowItem.modelData.type === "commit"
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: theme.spacingTiny / 2

                    Text {
                        width: parent.width
                        text: rowItem.modelData.left
                        textFormat: Text.PlainText
                        font.family: "monospace"
                        color: theme.textSecondary
                        font.pixelSize: theme.fontSizeSmall
                    }

                    Text {
                        width: parent.width
                        text: rowItem.modelData.right
                        textFormat: Text.PlainText
                        color: theme.textPrimary
                        font.pixelSize: theme.fontSizeSmall
                        wrapMode: Text.WordWrap
                        maximumLineCount: 2
                        elide: Text.ElideRight
                    }
                }

                Text {
                    visible: rowItem.modelData.type === "unit"
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter
                    text: rowItem.modelData.left
                    textFormat: Text.PlainText
                    color: theme.errorText
                    font.pixelSize: theme.fontSizeSmall
                    elide: Text.ElideRight
                }

                Text {
                    visible: rowItem.modelData.type === "cleanup"
                    anchors.left: parent.left
                    anchors.verticalCenter: parent.verticalCenter
                    text: rowItem.modelData.left
                    textFormat: Text.PlainText
                    color: theme.textSecondary
                    font.pixelSize: theme.fontSizeSmall
                }
                }
            }
        }
    }
}
