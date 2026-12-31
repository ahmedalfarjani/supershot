import QtQuick
import QtQuick.Effects
import qs.Commons
import qs.Commons as Commons
import qs.Ui

// Bar button for the SuperShot app. Left click takes an area screenshot,
// middle click the whole screen, right click opens the menu.
BarWidget {
  id: root
  moduleName: "io.github.ahmedalfarjani.supershot"
  implicitWidth: button.implicitWidth
  implicitHeight: button.implicitHeight

  property bool popupOpen: false
  property string pendingCommand: ""

  readonly property string pluginDir: decodeURIComponent(Qt.resolvedUrl(".").toString().replace(/^file:\/\//, ""))

  function close() {
    popupOpen = false
  }

  // Every argument passed here is a constant from this file.
  function supershot(args) {
    if (!root.bar) return
    var missing = Util.shellQuote(strings.t("missing"))
    root.bar.run('app="$(command -v supershot || echo "$HOME/.local/bin/supershot")"; '
      + 'if [ -x "$app" ]; then "$app" ' + args + '; '
      + 'else omarchy-notification-send SuperShot ' + missing + '; fi')
  }

  // Let the menu finish closing, so it is not part of the screenshot.
  function capture(args) {
    close()
    pendingCommand = args
    delay.restart()
  }

  function install() {
    close()
    if (!root.bar) return
    // Build outside the plugin folder: the shell watches it for changes.
    var command = 'CARGO_TARGET_DIR="$HOME/.cache/supershot/build" bash ' + Util.shellQuote(root.pluginDir + "install.sh")
    root.bar.run("omarchy-launch-floating-terminal-with-presentation " + Util.shellQuote(command))
  }

  Timer {
    id: delay
    interval: 250
    onTriggered: root.supershot(root.pendingCommand)
  }

  Commons.Translations { id: strings; directory: Qt.resolvedUrl("i18n") }

  BarIconButton {
    id: button
    anchors.fill: parent
    bar: root.bar
    iconComponent: logo
    tooltipText: strings.t("tooltip")
    onPressed: function(mouseButton) {
      if (mouseButton === Qt.RightButton) root.popupOpen = !root.popupOpen
      else if (mouseButton === Qt.MiddleButton) root.capture("full")
      else root.capture("region")
    }
  }

  // The SuperShot mark in one colour. The picture only gives the shape, so the
  // icon takes the bar's colour and follows the theme like its neighbours.
  Component {
    id: logo

    Item {
      Image {
        id: shape
        anchors.fill: parent
        source: Qt.resolvedUrl("assets/bar-icon.png")
        sourceSize: Qt.size(48, 48)
        visible: false
      }

      Rectangle {
        anchors.fill: parent
        color: button.foreground
        layer.enabled: true
        layer.effect: MultiEffect {
          maskEnabled: true
          maskSource: shape
          maskThresholdMin: 0.5
          maskSpreadAtMin: 1.0
        }
      }
    }
  }

  PopupCard {
    id: popup
    anchorItem: root
    bar: root.bar
    owner: root
    open: root.popupOpen
    contentWidth: popup.fittedContentWidth(Style.space(240))
    contentHeight: popup.fittedContentHeight(column.implicitHeight)

    Column {
      id: column
      width: parent.width

      PopupMenuRow { text: strings.t("area"); onTriggered: root.capture("region") }
      PopupMenuRow { text: strings.t("window"); onTriggered: root.capture("window") }
      PopupMenuRow { text: strings.t("full"); onTriggered: root.capture("full") }
      PopupMenuRow { text: strings.t("previous"); onTriggered: root.capture("previous") }
      PopupMenuRow { text: strings.t("restore"); onTriggered: root.capture("restore") }
      PopupMenuRow { text: strings.t("history"); onTriggered: root.capture("history") }
      PopupMenuRow { text: strings.t("install"); onTriggered: root.install() }
    }
  }
}
