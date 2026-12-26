import QtQuick

Item {
    id: root

    property var cleanup: null
    property string phase: ""
    property string popup: "none"

    Theme { id: theme }

    readonly property var choices: cleanup && cleanup.choices ? cleanup.choices : []
    property bool checked: false
    property int chosenKeep: 0

    readonly property var currentChoice: {
        for (var i = 0; i < choices.length; i++) {
            if (choices[i].keep === chosenKeep) return choices[i]
        }
        return choices.length > 0 ? choices[0] : null
    }

    readonly property int selectedKeep: currentChoice ? currentChoice.keep : 0

    visible: cleanup !== null && choices.length > 0
    implicitWidth: column.implicitWidth
    implicitHeight: column.implicitHeight

    property string lastPopup: "none"
    property string lastPhase: ""

    function resetChoice() {
        checked = false
        chosenKeep = cleanup ? cleanup.keep : 0
    }

    onPopupChanged: {
        if (popup === "show" && lastPopup !== "show") resetChoice()
        lastPopup = popup
    }
    onPhaseChanged: {
        if (lastPhase === "available" && phase !== "available") resetChoice()
        lastPhase = phase
    }
    onChoicesChanged: {
        var found = false
        for (var i = 0; i < choices.length; i++) {
            if (choices[i].keep === chosenKeep) found = true
        }
        if (!found) resetChoice()
    }

    function stepIndex() {
        for (var i = 0; i < choices.length; i++) {
            if (choices[i].keep === chosenKeep) return i
        }
        return 0
    }

    function step(delta) {
        var idx = stepIndex() + delta
        if (idx < 0 || idx >= choices.length) return
        chosenKeep = choices[idx].keep
    }

    Column {
        id: column
        width: parent.width
        spacing: theme.spacingSmall

        Row {
            spacing: theme.spacingSmall

            Rectangle {
                id: box
                width: 18
                height: 18
                radius: 3
                border.width: 1
                border.color: checkArea.activeFocus ? theme.focusOutline : theme.inputBorder
                color: root.checked ? theme.accentPrimary : "transparent"
                activeFocusOnTab: true

                Accessible.role: Accessible.CheckBox
                Accessible.name: root.cleanup ? root.cleanup.label : ""
                Accessible.checkable: true
                Accessible.checked: root.checked

                MouseArea {
                    id: checkArea
                    anchors.fill: parent
                    onClicked: {
                        box.forceActiveFocus()
                        root.checked = !root.checked
                    }
                }

                Keys.onReturnPressed: root.checked = !root.checked
                Keys.onSpacePressed: root.checked = !root.checked
            }

            Text {
                anchors.verticalCenter: box.verticalCenter
                text: root.cleanup ? root.cleanup.label : ""
                textFormat: Text.PlainText
                color: theme.textPrimary
                font.pixelSize: theme.fontSizeNormal
            }
        }

        Column {
            visible: root.checked
            width: column.width
            spacing: theme.spacingSmall

            Text {
                text: root.cleanup ? root.cleanup.note : ""
                textFormat: Text.PlainText
                color: theme.textSecondary
                font.pixelSize: theme.fontSizeSmall
                wrapMode: Text.WordWrap
                width: column.width
            }

            Row {
                spacing: theme.spacingSmall

                IconButton {
                    name: "Keep fewer generations"
                    icon: "minus"
                    enabled: root.stepIndex() > 0
                    onActivated: root.step(-1)
                }

                Text {
                    anchors.verticalCenter: parent.verticalCenter
                    text: root.currentChoice ? root.currentChoice.text : ""
                    textFormat: Text.PlainText
                    color: theme.textPrimary
                    font.pixelSize: theme.fontSizeNormal
                }

                IconButton {
                    name: "Keep more generations"
                    icon: "plus"
                    enabled: root.stepIndex() < root.choices.length - 1
                    onActivated: root.step(1)
                }
            }
        }
    }
}
