{ lib }:
let
  color =
    description:
    lib.mkOption {
      type = lib.types.nullOr (lib.types.strMatching "#[0-9a-fA-F]{6}");
      default = null;
      example = "#1e2127";
      inherit description;
    };
in
{
  options = lib.mapAttrs (_: color) {
    background = "Inside of the folder and password fields.";
    cardBackground = "Background of the panel and the password prompt.";
    surface = "Background of the summary list and tooltips.";
    border = "Border of the panel and the password prompt, progress bar track.";
    inputBorder = "Border of input fields, the checkbox and tooltips.";
    textPrimary = "Main text, normal button labels, icon buttons.";
    textSecondary = "Details, section labels, quiet button labels.";
    textOnAccent = "Label on primary and destructive buttons.";
    accentPrimary = "Primary button, ticked checkbox, progress bar fill.";
    accentHover = "Primary button under the pointer.";
    accentPressed = "Primary button while pressed.";
    accentNormal = "Normal button.";
    controlHover = "Normal, quiet and icon buttons under the pointer.";
    controlPressed = "Normal, quiet and icon buttons while pressed.";
    accentDestructive = "Destructive button (not shown today).";
    destructiveHover = "Destructive button, hovered or pressed (not shown today).";
    accentText = "Icon in informational and busy badges.";
    focusOutline = "Keyboard focus outline.";
    successText = "Icon in success badges.";
    warningText = "Warning lines and the warning badge icon.";
    errorText = "Error text, failed services, the error badge icon.";
    accentTint = "Background of informational and busy badges.";
    successTint = "Background of success badges.";
    warningTint = "Background of warning badges.";
    errorTint = "Background of error badges.";
  };

  environment =
    theme:
    let
      colors = lib.filterAttrs (_: value: value != null) theme;
    in
    lib.optionalAttrs (colors != { }) {
      FLAKE_UPDATER_PANEL_THEME = builtins.toJSON colors;
    };
}
