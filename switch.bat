@echo off
chcp 65001 >nul
setlocal EnableExtensions

rem Меню переключателя в одном окне: ничего не сворачивается и не дублируется.
rem Пункт можно передать параметром (switch.bat 5) - тогда без меню и без паузы, удобно для
rem ярлыка на рабочем столе.

rem Бинарник ищется в порядке: постоянная папка app (её не трогает cargo clean), потом сборочные
rem профили. Смысл в том, что конфиг и журнал лежат рядом с exe: если путь меняется вместе со
rem сборкой, вместе со сборкой меняются и настройки.
set "ROOT=%~dp0"
set "EXE="
if exist "%ROOT%app\switch.exe" set "EXE=%ROOT%app\switch.exe"
if not defined EXE if exist "%ROOT%target\release\switch.exe" set "EXE=%ROOT%target\release\switch.exe"
if not defined EXE if exist "%ROOT%target\debug\switch.exe" set "EXE=%ROOT%target\debug\switch.exe"
if not defined EXE (
    echo Бинарник switch.exe не найден. Соберите: cargo build --release -p switch-app -p switch-stub
    echo (окно настройки, если нужно: cargo build --release -p switch-ui)
    echo Одной --workspace --release нельзя: Cargo объединяет features крейта windows между
    echo пакетами, у switch.exe появляется импорт TaskDialogIndirect из comctl32 v6, и он
    echo не стартует (0xC0000139, в журнале ни строки).
    pause
    exit /b 1
)

rem Пути спрашиваем у самой программы, а не собираем из %~dp0: конфиг, имя журнала и
rem относительные пути действий живут в конфиге - угадать их значит однажды показать не тот файл.
set "CFG="
for /f "usebackq delims=" %%i in (`"%EXE%" --print-config`) do set "CFG=%%i"
if not defined CFG (
    echo Программа не вернула путь к конфигу
    pause
    exit /b 1
)

set "LOG="
for /f "usebackq delims=" %%i in (`"%EXE%" --print-log`) do set "LOG=%%i"
if not defined LOG set "LOG=%ROOT%switch.log"

set "NPP=%ProgramFiles(x86)%\Notepad++\notepad++.exe"
if not exist "%NPP%" set "NPP=%ProgramFiles%\Notepad++\notepad++.exe"
if not exist "%NPP%" set "NPP=notepad.exe"

if "%~1"=="" goto menu
set "SEL=%~1"
goto run

:menu
cls
echo QEX Switch
echo   программа: %EXE%
echo   конфиг:    %CFG%
echo   журнал:    %LOG%
echo.
echo   1  слушать клавиши
echo   2  записать hotkey
echo   3  записать double_hotkey
echo   4  самопроверка: отправить комбинацию и посмотреть, видит ли её слушатель
echo   5  открыть конфиг в Notepad++
echo   6  открыть журнал
echo   7  слушать и прятать срабатывание от приложений (--consume)
echo   8  автозапуск: показать, включить, выключить
echo   0  выход (по Enter)
echo.
set "SEL="
set "HIDE="
set /p "SEL=Пункт (по Enter - 0, выход): "
if not defined SEL exit /b 0

:run
rem switch.exe собран как GUI-процесс (без окна консоли), и cmd такому ребёнку не ждёт:
rem интерактивные пункты запускаем через start /wait, иначе меню убежит в pause, а рекордер
rem останется читать клавиши в этом же окне. Консоль ребёнок цепляет сам (attach в main).
if "%SEL%"=="1" goto listen
if "%SEL%"=="7" (set "HIDE=--consume"& goto listen)
if "%SEL%"=="2" (
    start "" /wait "%EXE%" --set-hotkey
    goto after
)
if "%SEL%"=="3" (
    start "" /wait "%EXE%" --set-double-hotkey
    goto after
)
if "%SEL%"=="4" goto selftest
if "%SEL%"=="8" goto autostart
if "%SEL%"=="5" (
    start "Конфиг" "%NPP%" "%CFG%"
    goto after
)
if "%SEL%"=="6" (
    start "Журнал" "%NPP%" "%LOG%"
    goto after
)
if "%SEL%"=="0" exit /b 0
echo неизвестный пункт: %SEL%
goto after

:listen
rem Два слушателя сработают на каждое нажатие дважды, поэтому прежний снимаем: taskkill сам
rem различает «нет такой задачи» и «убил», отдельная проверка не нужна.
rem /F оставляет в лотке картинку от мёртвого процесса, и новый слушатель может не подняться,
rem пока уходящий держит мьютекс. Штатный уход для этого и задуман --signal takeover, но
rem слушатель его пока только пишет в журнал (шаг 3 этапа). Когда вытеснение заработает,
rem сюда вернётся просьба уйти самому, а /F останется запасным вариантом.
taskkill /IM switch.exe /F >nul 2>&1
start "" /wait "%EXE%" %HIDE%
echo.
echo Слушатель остановлен.
goto after

:selftest
rem Пустой ответ = пустая строка в --selftest: программа сама возьмёт комбинацию из конфига.
set "COMBO="
set /p "COMBO=Комбинация (по Enter - hotkey из конфига): "
set "TIMES="
set /p "TIMES=Сколько раз (по Enter - 2): "
if not defined TIMES set "TIMES=2"
start "" /wait "%EXE%" --selftest "%COMBO%" --count "%TIMES%"
goto after

:autostart
rem Значение реестра читает и пишет только switch.exe: путь к себе и смысл «устаревшей» записи знает
rem программа, у батника своего толкования реестра не должно появиться. Пункт идёт через
rem start "" /wait, как запись хоткея: switch.exe - GUI-процесс, и без /wait меню убежало бы вперёд
rem строк вывода, которые ребёнок печатает в присоединённой консоли.
echo.
start "" /wait "%EXE%" --autostart status
echo.
set "AS="
set /p "AS=1 - включить эту копию, 2 - выключить, по Enter - ничего: "
if "%AS%"=="1" start "" /wait "%EXE%" --autostart on
if "%AS%"=="2" start "" /wait "%EXE%" --autostart off
if not "%AS%"=="1" if not "%AS%"=="2" echo ничего не меняем
goto after

:after
rem В режиме параметра выходим сразу: батник зовут ярлык или скрипт, pause ему не нужен.
if not "%~1"=="" exit /b 0
echo.
pause
goto menu
