@echo off
chcp 65001 >nul
setlocal EnableExtensions

rem Быстрый старт: слушатель клавиш + конфиг в Notepad++.
rem Всё лежит рядом с switch.exe: конфиг, switch.log, stub.log.

set "ROOT=%~dp0"
set "EXE="
if exist "%ROOT%target\release\switch.exe" set "EXE=%ROOT%target\release\switch.exe"
if not defined EXE if exist "%ROOT%target\debug\switch.exe" set "EXE=%ROOT%target\debug\switch.exe"
if not defined EXE (
    echo Бинарник switch.exe не найден. Соберите: cargo build --workspace
    pause
    exit /b 1
)

rem Два слушателя на одной клавиатуре сработают на каждое нажатие дважды.
rem /FI ищет имя образа точно: Punto Switcher (punto.exe) под строковый поиск не попадает.
tasklist /FI "IMAGENAME eq switch.exe" | find /i "switch.exe" >nul
if not errorlevel 1 (
    echo Уже был запущен switch.exe - перезапускаю
    taskkill /IM switch.exe /F >nul 2>&1
)

rem --init печатает путь к конфигу единственной строкой и создаёт файл, если его нет.
set "CFG="
for /f "usebackq delims=" %%i in (`"%EXE%" --init`) do set "CFG=%%i"
if not defined CFG (
    echo Не удалось прочитать путь к конфигу
    pause
    exit /b 1
)

start "QEX Switch" "%EXE%"

set "NPP=%ProgramFiles(x86)%\Notepad++\notepad++.exe"
if not exist "%NPP%" set "NPP=%ProgramFiles%\Notepad++\notepad++.exe"
if exist "%NPP%" ( "%NPP%" "%CFG%" ) else ( notepad "%CFG%" )

echo Программа: %EXE%
echo Конфиг:    %CFG%
echo Логи:      рядом с конфигом - switch.log и stub.log
echo.
echo Слушатель в отдельном окне, Ctrl+C в нём останавливает.
pause
