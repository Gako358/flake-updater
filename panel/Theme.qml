import QtQuick
import Quickshell

QtObject {
    readonly property var overrides: {
        try {
            return JSON.parse(Quickshell.env("FLAKE_UPDATER_PANEL_THEME")) || {};
        } catch (error) {
            return {};
        }
    }

    readonly property color background: overrides.background || "#16181d"
    readonly property color cardBackground: overrides.cardBackground || "#1e2127"
    readonly property color surface: overrides.surface || "#272b33"
    readonly property color border: overrides.border || "#3b414d"
    readonly property color inputBorder: overrides.inputBorder || "#7a8294"
    readonly property color textPrimary: overrides.textPrimary || "#f0f2f5"
    readonly property color textSecondary: overrides.textSecondary || "#aab1bf"
    readonly property color textOnAccent: overrides.textOnAccent || "#ffffff"
    readonly property color accentPrimary: overrides.accentPrimary || "#2f6fe0"
    readonly property color accentHover: overrides.accentHover || "#2a63c9"
    readonly property color accentPressed: overrides.accentPressed || "#2456b0"
    readonly property color accentNormal: overrides.accentNormal || "#353b47"
    readonly property color controlHover: overrides.controlHover || "#424957"
    readonly property color controlPressed: overrides.controlPressed || "#2c313b"
    readonly property color accentDestructive: overrides.accentDestructive || "#c23b3b"
    readonly property color destructiveHover: overrides.destructiveHover || "#ad3434"
    readonly property color accentText: overrides.accentText || "#8ab4ff"
    readonly property color focusOutline: overrides.focusOutline || "#8ab4ff"
    readonly property color successText: overrides.successText || "#6fd39b"
    readonly property color warningText: overrides.warningText || "#f5c362"
    readonly property color errorText: overrides.errorText || "#ff9a94"
    readonly property color accentTint: overrides.accentTint || "#2a3344"
    readonly property color successTint: overrides.successTint || "#26352f"
    readonly property color warningTint: overrides.warningTint || "#3a3529"
    readonly property color errorTint: overrides.errorTint || "#3a3033"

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
