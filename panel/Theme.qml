import QtQuick

QtObject {
    readonly property color background: "#16181d"
    readonly property color cardBackground: "#1e2127"
    readonly property color surface: "#272b33"
    readonly property color border: "#3b414d"
    readonly property color inputBorder: "#7a8294"
    readonly property color textPrimary: "#f0f2f5"
    readonly property color textSecondary: "#aab1bf"
    readonly property color accentPrimary: "#2f6fe0"
    readonly property color accentHover: "#2a63c9"
    readonly property color accentPressed: "#2456b0"
    readonly property color accentNormal: "#353b47"
    readonly property color controlHover: "#424957"
    readonly property color controlPressed: "#2c313b"
    readonly property color accentDestructive: "#c23b3b"
    readonly property color destructiveHover: "#ad3434"
    readonly property color accentText: "#8ab4ff"
    readonly property color focusOutline: "#8ab4ff"
    readonly property color successText: "#6fd39b"
    readonly property color warningText: "#f5c362"
    readonly property color errorText: "#ff9a94"
    readonly property color accentTint: "#2a3344"
    readonly property color successTint: "#26352f"
    readonly property color warningTint: "#3a3529"
    readonly property color errorTint: "#3a3033"

    readonly property int radius: 10
    readonly property int radiusCard: 14
    readonly property int spacingTiny: 4
    readonly property int spacingSmall: 8
    readonly property int spacingMedium: 12
    readonly property int spacingLarge: 20

    readonly property int fontSizeTitle: 18
    readonly property int fontSizeNormal: 13
    readonly property int fontSizeSmall: 12
    readonly property int fontSizeLabel: 11

    readonly property bool reducedMotion: {
        var hints = Application.styleHints.accessibility
        return !!hints && hints.motionPreference !== undefined
            && hints.motionPreference === Qt.ReducedMotion
    }
}
