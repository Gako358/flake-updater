pragma ComponentBehavior: Bound
import QtQuick
import "Logic.js" as Logic

Rectangle {
    id: root

    property var status: null
    property var entries: null
    property bool historyFailed: false
    property int maxListHeight: 240
    property string page: "main"
    readonly property bool scrollHovered: root.page === "history" ? historyPageItem.hovered
        : root.page === "roll-back" ? rollBackPage.hovered
        : summaryView.hovered
    readonly property var rollBackChoices: (root.status && root.status.roll_back_choices) || []

    signal invoke(string action)
    signal choose(string path, string configuration)
    signal historyRequested()

    Theme { id: theme }

    width: 400
    color: theme.cardBackground
    radius: theme.radiusCard
    border.width: 1
    border.color: theme.border
    implicitHeight: content.implicitHeight + 2 * theme.spacingLarge
    focus: true

    Keys.onEscapePressed: root.invoke("hide")

    readonly property var view: root.status ? root.status.view : null
    readonly property var badgeInfo: Logic.badge(root.status)
    readonly property var splitInfo: Logic.splitDetails(root.view ? root.view.details : [])
    readonly property var warningLines: root.splitInfo.warnings
    readonly property var restLines: root.splitInfo.rest
    readonly property bool summaryVisible: root.status !== null && root.status.summary !== null
        && (root.status.phase === "ready" || (root.status.phase === "done" && root.showingSummary))
    readonly property bool showSummaryButtonVisible: root.status !== null
        && root.status.phase === "done" && root.status.summary !== null

    property bool showingSummary: false
    property string lastPopup: "none"

    onStatusChanged: {
        var popup = root.status ? root.status.popup : "none"
        if (root.lastPopup === "show" && popup !== "show") {
            root.page = "main"
            root.showingSummary = false
        }
        root.lastPopup = popup
    }

    onRollBackChoicesChanged: {
        if (root.page === "roll-back" && root.rollBackChoices.length === 0) root.page = "main"
    }

    function activateAction(action) {
        if (action === "roll-back" && root.rollBackChoices.length > 0) {
            root.page = "roll-back"
            return
        }
        root.invoke(root.mappedAction(action))
    }

    function mappedAction(action) {
        if (action === "update" && cleanupControls.visible && cleanupControls.checked) {
            return "update-clean-" + cleanupControls.selectedKeep
        }
        return action
    }

    Column {
        id: content
        anchors.fill: parent
        anchors.margins: theme.spacingLarge
        spacing: theme.spacingMedium

        Item {
            id: header
            width: content.width
            height: Math.max(badge.height, 32)

            ToneBadge {
                id: badge
                anchors.left: parent.left
                anchors.verticalCenter: parent.verticalCenter
                tone: root.badgeInfo ? root.badgeInfo.tone : "accent"
                icon: root.badgeInfo ? root.badgeInfo.icon : "box"
            }

            Text {
                id: titleText
                anchors.left: badge.right
                anchors.leftMargin: theme.spacingSmall
                anchors.right: navButton.left
                anchors.rightMargin: theme.spacingSmall
                anchors.verticalCenter: badge.verticalCenter
                text: root.view ? root.view.title : ""
                textFormat: Text.PlainText
                color: theme.textPrimary
                font.pixelSize: theme.fontSizeTitle
                font.bold: true
                wrapMode: Text.WordWrap
            }

            IconButton {
                id: closeButton
                width: 32
                height: 32
                anchors.top: parent.top
                anchors.right: parent.right
                name: "Close"
                icon: "cross"
                tooltip: "Closes this window. A running update continues."
                onActivated: root.invoke("hide")
            }

            IconButton {
                id: navButton
                width: 32
                height: 32
                anchors.top: parent.top
                anchors.right: closeButton.left
                anchors.rightMargin: 4
                name: root.page !== "main" ? "Back" : "History"
                icon: root.page !== "main" ? "back" : "history"
                tooltip: root.page !== "main"
                    ? "Returns to the update page."
                    : "Shows up to 50 recent updates, switches and roll backs."
                onActivated: {
                    if (root.page !== "main") {
                        root.page = "main"
                    } else {
                        root.page = "history"
                        root.historyRequested()
                    }
                }
            }
        }

        Column {
            id: mainBody
            width: content.width
            visible: root.page === "main"
            spacing: theme.spacingMedium

            Text {
                visible: text.length > 0
                text: root.view ? root.view.message : ""
                textFormat: Text.PlainText
                color: theme.textPrimary
                font.pixelSize: theme.fontSizeNormal
                wrapMode: Text.WordWrap
                width: mainBody.width
            }

            Column {
                width: mainBody.width
                spacing: theme.spacingTiny
                visible: root.warningLines.length > 0

                Repeater {
                    model: root.warningLines
                    delegate: Row {
                        id: warningRow
                        required property string modelData
                        width: mainBody.width
                        spacing: theme.spacingSmall

                        Icon {
                            name: "warning"
                            color: theme.warningText
                        }

                        Text {
                            text: warningRow.modelData
                            textFormat: Text.PlainText
                            color: theme.warningText
                            font.pixelSize: theme.fontSizeSmall
                            wrapMode: Text.WordWrap
                            width: mainBody.width - 20 - theme.spacingSmall
                        }
                    }
                }
            }

            Column {
                width: mainBody.width
                spacing: theme.spacingTiny
                visible: root.restLines.length > 0

                Repeater {
                    model: root.restLines
                    delegate: Text {
                        required property string modelData
                        text: modelData
                        textFormat: Text.PlainText
                        color: theme.textSecondary
                        font.pixelSize: theme.fontSizeSmall
                        wrapMode: Text.WordWrap
                        width: mainBody.width
                    }
                }
            }

            ProgressLine {
                width: mainBody.width
                visible: root.view !== null && root.view.progress !== null
                percent: (root.view && root.view.progress) ? root.view.progress.percent : 0
                text: (root.view && root.view.progress) ? root.view.progress.text : ""
            }

            SetupPage {
                width: mainBody.width
                setup: (root.status && root.status.setup) ? root.status.setup : null
                onChoose: (path, configuration) => root.choose(path, configuration)
            }

            CleanupControls {
                id: cleanupControls
                width: mainBody.width
                cleanup: (root.status && root.status.cleanup) ? root.status.cleanup : null
                phase: root.status ? root.status.phase : ""
                popup: root.status ? root.status.popup : "none"
            }

            SummaryView {
                id: summaryView
                width: mainBody.width
                visible: root.summaryVisible
                summary: (root.status && root.status.summary) ? root.status.summary : null
                maxListHeight: root.maxListHeight
            }

            ActionArea {
                width: mainBody.width
                buttons: root.view ? root.view.buttons : []
                phase: root.status ? root.status.phase : ""
                showSummaryButton: root.showSummaryButtonVisible
                onActivated: action => root.activateAction(action)
                onSummaryToggled: root.showingSummary = !root.showingSummary
            }
        }

        RollBackPage {
            id: rollBackPage
            width: content.width
            visible: root.page === "roll-back"
            choices: root.rollBackChoices
            maxListHeight: root.maxListHeight
            onChosen: action => {
                root.page = "main"
                root.invoke(action)
            }
        }

        HistoryPage {
            id: historyPageItem
            width: content.width
            visible: root.page === "history"
            entries: root.entries
            failed: root.historyFailed
        }
    }
}
