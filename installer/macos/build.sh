#!/usr/bin/env bash
# Сборка .app и .dmg qexSwitcher для macOS.
#
#   installer/macos/build.sh                       # cargo → .app → ad-hoc подпись → .dmg → замеры
#   installer/macos/build.sh --skip-compile        # взять готовые target/release/{switch,stub,switch-ui}
#   installer/macos/build.sh --version 0.4.0       # перебить версию из Cargo.toml
#   installer/macos/build.sh --out /tmp/pkg        # каталог результата
#   installer/macos/build.sh --autostart install    # поставит LaunchAgent на собранный бандл
#   installer/macos/build.sh --autostart status     # что видит launchctl (сборку не трогает)
#   installer/macos/build.sh --autostart remove     # снять автозапуск (сборку не трогает)
#   installer/macos/build.sh --app-dir DIR          # куда бандл установлен (для install)
#
# --autostart status и remove намеренно не собирают код: проверять состояние автозапуска нужно уметь
# и после того, как дерево уже переключено на другую ветку.
#
# Зачем скрипт, а не три команды: порядок «cargo → бандл → подпись изнутри наружу → dmg → хеши»
# повторяется при каждой сборке релиза, и ошибки в нём (подписать бандл раньше бинарников, положить
# рабочий config.json из dev-дерева, забыть stub рядом со switch) дешевле закрыть кодом, чем памяткой.
#
# Конфиг в стаджинг не кладётся намеренно: на macOS он живёт в ~/Library/Application Support/
# qexSwitcher/ (решение 5 Этапа 0), и первый запуск создаёт его сам через config::locate().
#
# Подпись ad-hoc (--sign -): аккаунта разработчика нет, поэтому notarization недоступна, и Gatekeeper
# такой бандл отвергнет. Скрипт печатает вердикт `spctl` как факт, а не как ошибку: пользователю нужно
# снять карантин вручную, и это описано на странице установки.
#
# Результат: <out>/qexSwitcher-<версия>-mac-<арх>.dmg, <out>/qexSwitcher.app (то, что лежит внутри),
# и <out>/build-journal.txt со всеми числами этого прогона.

set -euo pipefail

VERSION=""
SKIP_COMPILE=0
OUT=""
AUTOSTART=""
APP_DIR=""
# Решение 1 Этапа 0: нижняя граница — 13.0, потому что автозапуск и API берутся из 13.
DEPLOY_TARGET="13.0"
BUNDLE_ID="com.qex.switcher"
APP_NAME="qexSwitcher"

while [ $# -gt 0 ]; do
  case "$1" in
    --skip-compile) SKIP_COMPILE=1; shift ;;
    --version) VERSION="$2"; shift 2 ;;
    --out) OUT="$2"; shift 2 ;;
    --autostart) AUTOSTART="$2"; shift 2 ;;
    --app-dir) APP_DIR="$2"; shift 2 ;;
    --deploy-target) DEPLOY_TARGET="$2"; shift 2 ;;
    -h | --help)
      sed -n '1,30p' "$0"
      exit 0
      ;;
    *)
      echo "неизвестный аргумент: $1" >&2
      exit 2
      ;;
  esac
done

REPO="$(cd "$(dirname "$0")/../.." && pwd)"
[ -n "$OUT" ] || OUT="$REPO/target/pkg"
STAGE="$OUT/stage"
APP="$STAGE/$APP_NAME.app"
JOURNAL="$OUT/build-journal.txt"

log() {
  # Одна строка — и в консоль, и в журнал прогона: по журналу потом сверяется, чем именно
  # отличаются две сборки с одинаковым номером.
  printf '%s\n' "$*" | tee -a "$JOURNAL"
}

fail() {
  printf '%s\n' "ОШИБКА: $*" | tee -a "$JOURNAL" >&2
  exit 1
}

# --- версия -----------------------------------------------------------------------------

mkdir -p "$OUT"
# Журнал перезаписывается только когда реально собирается артефакт: `--autostart status|remove`
# отвечают до сборки и не должны стирать числа предыдущего прогона.
case "$AUTOSTART" in
  status | remove) ;;
  *) : >"$JOURNAL" ;;
esac

if [ -z "$VERSION" ]; then
  # Первая строка `version = "..."` в Cargo.toml стоит в [workspace.package] — так msi, dmg и тег
  # релиза не разъезжаются. `sub` дважды, а не жадный `gsub(/.*"/)`: последний съедал и кавычку,
  # и значение целиком (проверено на мини — версия выходила пустой).
  VERSION="$(awk '/^version[[:space:]]*=[[:space:]]*"/ { sub(/^[^"]*"/, ""); sub(/".*$/, ""); print; exit }' \
    "$REPO/Cargo.toml")"
  [ -n "$VERSION" ] || fail "в $REPO/Cargo.toml не нашлась строка version"
fi

ARCH="$(uname -m)"

# --- автозапуск -------------------------------------------------------------------------

LAUNCH_AGENT="$HOME/Library/LaunchAgents/$BUNDLE_ID.plist"
LABEL="$BUNDLE_ID"
[ -n "$APP_DIR" ] || APP_DIR="$HOME/Applications/$APP_NAME.app"

autostart_status() {
  if [ ! -f "$LAUNCH_AGENT" ]; then
    log "автозапуск: файла нет ($LAUNCH_AGENT)"
    return 0
  fi
  # Только информативный вывод: `launchctl print` возвращает nonzero, если агент не загружен,
  # поэтому его статус здесь не проверяется.
  launchctl print "gui/$(id -u)/$LABEL" 2>&1 |
    awk '/state = |pid = |last exit code = |program = / { print "  launchd: " $0 }' | tee -a "$JOURNAL"
  local count
  count="$(pgrep -x switch | awk 'END { print NR + 0 }' || true)"
  log "автозапуск: процессов switch сейчас ${count:-0}"
}

autostart_remove() {
  launchctl bootout "gui/$(id -u)/$LABEL" >/dev/null 2>&1 || true
  rm -f "$LAUNCH_AGENT"
  log "автозапуск: снят"
}

autostart_install() {
  # Путь внутрь бандла, а не в dev-дерево: право «Расширенных возможностей» привязано к бандлу
  # (решение 4 Этапа 0), и агент обязан поднимать именно установленную копию.
  [ -d "$APP_DIR" ] || fail "нет бандла по пути $APP_DIR — сначала поставь его в ~/Applications"
  mkdir -p "$(dirname "$LAUNCH_AGENT")" "$HOME/Library/Application Support/$APP_NAME"
  cat >"$LAUNCH_AGENT" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>$LABEL</string>
  <key>ProgramArguments</key>
  <array>
    <string>$APP_DIR/Contents/MacOS/switch</string>
  </array>
  <key>RunAtLoad</key><true/>
  <!-- KeepAlive выключен намеренно: слушатель сам поднимает себя по сигналу reload
       (restart_self в crates/app/src/main.rs), и launchd с KeepAlive устроил бы гонку за
       замок экземпляра вместо одного процесса. -->
  <key>KeepAlive</key><false/>
  <key>ProcessType</key><string>Interactive</string>
  <key>StandardOutPath</key><string>$HOME/Library/Application Support/$APP_NAME/launchd.out.log</string>
  <key>StandardErrorPath</key><string>$HOME/Library/Application Support/$APP_NAME/launchd.err.log</string>
</dict>
</plist>
PLIST
  launchctl bootout "gui/$(id -u)/$LABEL" >/dev/null 2>&1 || true
  launchctl bootstrap "gui/$(id -u)" "$LAUNCH_AGENT" || fail "launchctl bootstrap вернул nonzero"
  log "автозапуск: $LAUNCH_AGENT поставлен, путь запуска — $APP_DIR/Contents/MacOS/switch"
  autostart_status
}

# Статус и снятие не требуют собранного бандла, поэтому отвечают сразу.
case "$AUTOSTART" in
  status) autostart_status; exit 0 ;;
  remove) autostart_remove; exit 0 ;;
  "" | install) ;;
  *) fail "--autostart принимает install, status или remove" ;;
esac

log "qexSwitcher $VERSION · mac-$ARCH · нижняя граница $DEPLOY_TARGET"
log "macOS $(sw_vers -productVersion) · сборка $(sw_vers -buildVersion)"

# --- сборка кода ------------------------------------------------------------------------

if [ "$SKIP_COMPILE" -eq 0 ]; then
  # Ровно три пакета, не --workspace: crates/win под macOS не собирается (он про Win32).
  # crates/ui здесь же, потому что без окна настройки человеку негде поменять хоткей: иконки в
  # строке состояния пока нет, а `switch --settings` ищет switch-ui рядом со своим файлом.
  export MACOSX_DEPLOYMENT_TARGET="$DEPLOY_TARGET"
  log "-> cargo build --release -p switch-app -p switch-stub -p switch-ui"
  (cd "$REPO" && cargo build --release -p switch-app -p switch-stub -p switch-ui) >>"$JOURNAL" 2>&1 ||
    fail "cargo build вернул nonzero — подробности в $JOURNAL"
fi

BIN="$REPO/target/release/switch"
STUB_BIN="$REPO/target/release/stub"
UI_BIN="$REPO/target/release/switch-ui"
[ -x "$BIN" ] || fail "нет $BIN — убери --skip-compile"
[ -x "$STUB_BIN" ] || fail "нет $STUB_BIN — собери switch-stub"
[ -x "$UI_BIN" ] || fail "нет $UI_BIN — собери switch-ui, иначе бандл нечем открыть"

# --- стаджинг бандла --------------------------------------------------------------------

rm -rf "$STAGE"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/switch"
cp "$STUB_BIN" "$APP/Contents/MacOS/stub"
cp "$UI_BIN" "$APP/Contents/MacOS/switch-ui"
chmod 755 "$APP/Contents/MacOS/switch" "$APP/Contents/MacOS/stub" "$APP/Contents/MacOS/switch-ui"

# LSUIElement — чтобы фоновый слушатель не плодил иконку в Dock: на Windows то же делает
# запуск без консоли, на macOS об этом говорит только этот ключ.
cat >"$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>$BUNDLE_ID</string>
  <key>CFBundleName</key><string>$APP_NAME</string>
  <key>CFBundleDisplayName</key><string>$APP_NAME</string>
  <key>CFBundleExecutable</key><string>switch</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>$DEPLOY_TARGET</string>
  <key>LSUIElement</key><true/>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

plutil -lint "$APP/Contents/Info.plist" >>"$JOURNAL" 2>&1 || fail "Info.plist не проходит plutil -lint"
# `du -s -h`, а не `du -H -h`: на BSD флаг `-H` значит «брать размер симлинка», а не «человекочитаемо»,
# и без `-s` печатает по строке на каждый каталог (замер на мини).
log "бандл: $APP ($(du -s -h "$APP" | awk '{ print $1 }'))"

# --- подпись ----------------------------------------------------------------------------

# Изнутри наружу: сначала исполняемые файлы, потом бандл. Обратный порядок даёт «bundle is signed
# but its contents are not», и `codesign --verify` такой бандл отвергает.
for target in "$APP/Contents/MacOS/switch" "$APP/Contents/MacOS/stub" "$APP/Contents/MacOS/switch-ui"; do
  codesign --force --sign - --identifier "$BUNDLE_ID.$(basename "$target")" "$target" >>"$JOURNAL" 2>&1 ||
    fail "не удалось подписать $target"
done
codesign --force --sign - --identifier "$BUNDLE_ID" "$APP" >>"$JOURNAL" 2>&1 ||
  fail "не удалось подписать бандл"
codesign --verify --strict --verbose=2 "$APP" >>"$JOURNAL" 2>&1 || fail "codesign --verify отверг бандл"

# Что именно врезано в бинарник — по этим строкам видно, меняется ли идентичность при пересборке
# (вопрос про право Accessibility на Этапе 0.4).
codesign -dvv "$APP" 2>&1 | awk -F'= ' '/^(Identifier|Format|CodeDirectory|TeamIdentifier|Sealed Resources)/ { print "  подпись: " $0 }' |
  tee -a "$JOURNAL"

# Gatekeeper на ad-hoc подписи отвергает запуск — это ожидание, а не поломка: снимает его человек
# через «Открыть» в контекстном меню Finder (право Accessiility привязано к бандлу, не к dmg).
GK="$(spctl -a -vv -t exec "$APP" 2>&1 || true)"
log "spctl: $(printf '%s' "$GK" | tr '\n' ' ')"

# --- dmg --------------------------------------------------------------------------------

ln -s /Applications "$STAGE/Applications"
DMG="$OUT/$APP_NAME-$VERSION-mac-$ARCH.dmg"
rm -f "$DMG"
# -volname важен: человек видит имя тома в Finder, и оно должно совпадать с именем продукта.
hdiutil create -volname "$APP_NAME" -srcfolder "$STAGE" -ov -format UDZO "$DMG" >>"$JOURNAL" 2>&1 ||
  fail "hdiutil create вернул nonzero"

log "артефакт: $(basename "$DMG") ($(du -s -h "$DMG" | awk '{ print $1 }'))"
for f in "$DMG" "$APP/Contents/MacOS/switch" "$APP/Contents/MacOS/stub" "$APP/Contents/MacOS/switch-ui"; do
  log "sha256 $(shasum -a 256 "$f" | awk '{ print $1 }')  $(basename "$f")"
done
# minos из Mach-O — то, что реально заявляет бинарник. MACOSX_DEPLOYMENT_TARGET влияет на него,
# и это проверяется здесь, а не верой на слово.
MINOS="$(otool -l "$APP/Contents/MacOS/switch" | awk '/LC_BUILD_VERSION/{f=1} f && /minos/ { print $2; exit }')"
log "minos в Mach-O: ${MINOS:-не найдено} (заявлено в Info.plist: $DEPLOY_TARGET)"

# --- итог -------------------------------------------------------------------------------

if [ "$AUTOSTART" = "install" ]; then
  autostart_install
fi

log "готово: $DMG"
