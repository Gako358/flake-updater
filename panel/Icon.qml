import QtQuick
import QtQuick.Shapes

Item {
    id: root

    property string name: ""
    property color color: "#ffffff"
    property int size: 20

    implicitWidth: size
    implicitHeight: size

    // Paths are drawn on a 24x24 grid; the Shape below is scaled from that to `size`.
    readonly property var paths: ({
        download: "M12 4 V15 M7 10.5 L12 15.5 L17 10.5 M5 20 H19",
        box: "M12 3 L20 7.5 V16.5 L12 21 L4 16.5 V7.5 Z M4 7.5 L12 12 L20 7.5 M12 12 V21",
        check: "M5 12.5 L10 17.5 L19 7.5",
        warning: "M12 3.5 L21.5 20 H2.5 Z M12 10 V14.5 M12 17 V17.2",
        cross: "M7 7 L17 17 M17 7 L7 17",
        ring: "M12 3.5 A8.5 8.5 0 1 1 3.5 12",
        restart: "M19.5 12 A7.5 7.5 0 1 1 17 6.5 M17.5 2.5 V7 H13",
        folder: "M3 7 V18 A1.5 1.5 0 0 0 4.5 19.5 H19.5 A1.5 1.5 0 0 0 21 18 V9 A1.5 1.5 0 0 0 19.5 7.5 H12 L10 5 H4.5 A1.5 1.5 0 0 0 3 6.5 Z",
        lock: "M6 11 H18 V20 H6 Z M8.5 11 V8 A3.5 3.5 0 0 1 15.5 8 V11",
        history: "M12 7.5 V12 L15 14 M3.5 12 A8.5 8.5 0 1 0 6 6 M6 2.5 V6 H9.5",
        back: "M19 12 H5 M11 6 L5 12 L11 18",
        chevron: "M9 6 L15 12 L9 18",
        minus: "M6 12 H18",
        plus: "M6 12 H18 M12 6 V18"
    })

    Shape {
        id: shape
        width: 24
        height: 24
        scale: root.size / 24
        transformOrigin: Item.TopLeft
        antialiasing: true

        ShapePath {
            strokeWidth: 2
            strokeColor: root.color
            fillColor: "transparent"
            capStyle: ShapePath.RoundCap
            joinStyle: ShapePath.RoundJoin

            PathSvg { path: root.paths[root.name] || "" }
        }
    }
}
