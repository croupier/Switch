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
    echo Бинарник switch.exe не найден. Соберите по отдельности:
    echo     cargo build --release -p switch-app -p switch-stub
    echo     cargo build --release -p switch-ui - это окно настройки
    echo Одной командой --workspace --release нельзя: Cargo объединяет features крейта windows между
    echo пакетами, у switch.exe появляется импорт TaskDialogIndirect из comctl32 v6, и он не стартует
    echo с кодом 0xC0000139, в журнале ни строки.
    pause
    exit /b 1
)

rem Пути спрашиваем у самой программы, а не собираем из %~dp0: конфиг, имя журнала и
rem относительные пути действий живут в конфиге - угадать их значит однажды показать не тот файл.
rem
rem Но спрашиваем вежливо, с запасным вариантом: switch.exe собран как GUI-процесс, а cmd такому
rem ребёнку не ждёт (об этом же сказано у :run). Строка вывода успевает потеряться, и тогда меню
rem умирало на «Программа не вернула путь к конфигу». Запасной путь - рядом с бинарником: это и
rem есть значение по умолчанию, то же, что печатает сама программа без --config.
for %%i in ("%EXE%") do set "BINDIR=%%~dpi"
set "CFG="
for /f "usebackq delims=" %%i in (`"%EXE%" --print-config`) do set "CFG=%%i"
if not defined CFG set "CFG=%BINDIR%config.json"

set "LOG="
for /f "usebackq delims=" %%i in (`"%EXE%" --print-log`) do set "LOG=%%i"
if not defined LOG set "LOG=%BINDIR%switch.log"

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
echo   4  самопроверка на себе: слушает и отправляет себе (живого слушателя не вытесняет)
echo   9  отправить комбинацию живому слушателю (--send, ничего не меняя в нём)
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
if "%SEL%"=="9" goto send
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
rem Штатное вытеснение есть (`--signal takeover`, а обычный запуск сам стучится в работающую копию
rem и снимает её, если та не вышла за отведённое время), но пункту меню нужен именно /F: он
rem заканчивается всегда, даже если слушатель завис и на сигнал не ответил. Цена — картинка от
rem мёртвого процесса в лотке до первого наведения; имя и мьютекс освобождает система.
taskkill /IM switch.exe /F >nul 2>&1
start "" /wait "%EXE%" %HIDE%
echo.
echo Слушатель остановлен.
goto after

:selftest
rem Пустой ответ = пустая строка в --selftest: программа сама возьмёт комбинацию из конфига.
rem Живого слушателя режим не вытесняет (пункт 1.4 аудита 2026-12-08): он ставит свой хук и сам же
rem завершает процесс, поэтому после него клавиши остались бы без слушателя. Для рабочей копии -
rem пункт 9 (--send), для самопроверки сначала switch.exe --stop-listener.
echo (живой слушатель остаётся на месте: для него пункт 9; здесь проверка на себе)
echo.
set "COMBO="
set /p "COMBO=Комбинация (по Enter - hotkey из конфига): "
set "TIMES="
set /p "TIMES=Сколько раз (по Enter - 2): "
if not defined TIMES set "TIMES=2"
start "" /wait "%EXE%" --selftest "%COMBO%" --count "%TIMES%"
goto after

:send
rem Проверка живой копии: --send только впрыскивает комбинацию, хук не ставит и слушателя не трогает.
rem Комбинацию из конфига тут не подставить: --send требует свой ключ, пустая строка - ошибка разбора.
set "COMBO="
set /p "COMBO=Комбинация (например ctrl+shift): "
if not defined COMBO (
    echo пустая комбинация не отправляется: для hotkey из конфига - пункт 4
    goto after
)
set "TIMES="
set /p "TIMES=Сколько раз (по Enter - 2): "
if not defined TIMES set "TIMES=2"
start "" /wait "%EXE%" --send "%COMBO%" --count "%TIMES%"
echo.
echo Отправлено. Сработало ли - видно в журнале (пункт 6).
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
