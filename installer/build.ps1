# Сборка MSI-установщика qexSwitcher для Windows.
#
#   installer\build.ps1                 # собрать код, подготовить стаджинг, собрать msi
#   installer\build.ps1 -SkipCompile    # взять готовые target\release\*.exe
#   installer\build.ps1 -Version 0.2.0  # перебить версию из Cargo.toml
#
# Зачем скрипт, а не одна команда wix: product.wxs не хранит пути к бинарникам — WiX умеет тянуть
# файлы только из готового каталога. Порядок «cargo → стаджинг → wix» повторяется при каждой сборке
# релиза, и ошибки в нём (забыть switch-ui.exe, положить рабочий config.json из корня репозитория)
# дешевле закрыть кодом, чем памяткой.
#
# config.json в стаджинге создаёт сам `switch.exe --init`, а не копируется: иначе в установщик
# однажды уедет чей-нибудь рабочий конфиг с назначенными хоткеями и галками.
#
# Результат: target\msi\qexSwitcher-<версия>-win-x64.msi и каталог target\msi\stage, из которого он
# собран (его можно открыть глазами перед установкой).

[CmdletBinding()]
param(
    # Если пусто — версия берётся из [workspace.package] в Cargo.toml, чтобы msi, exe и тег релиза
    # не разъехались.
    [string]$Version = "",
    # Пропустить cargo: полезен, когда бинарники собраны этой же рукой минуту назад.
    [switch]$SkipCompile,
    # Каталог для итогового msi; по умолчанию target\msi.
    [string]$OutDir = ""
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Path $PSScriptRoot -Parent
if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path -Path $repoRoot -ChildPath "target\msi"
}
$stageDir = Join-Path -Path $OutDir -ChildPath "stage"
$releaseDir = Join-Path -Path $repoRoot -ChildPath "target\release"
$manifest = Join-Path -Path $repoRoot -ChildPath "Cargo.toml"

function Get-WorkspaceVersion {
    # Первая строка `version = "..."` в Cargo.toml стоит в [workspace.package]; секция
    # [workspace.dependencies] начинается с имён пакетов, поэтому не мешает.
    $found = Select-String -Path $manifest -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1
    if ($null -eq $found) {
        throw "В $manifest не нашлась строка version"
    }
    return $found.Matches[0].Groups[1].Value
}

if ([string]::IsNullOrWhiteSpace($Version)) {
    $Version = Get-WorkspaceVersion
}
Write-Host "qexSwitcher $Version"

if (-not $SkipCompile) {
    # ДВА вызова cargo, не один: crates/ui исключён из default-members, потому что объединение
    # features крейта windows добавляет в switch.exe импорт TaskDialogIndirect, и слушатель умирает
    # в загрузчике с 0xC0000139 без строк в журнале. См. комментарий в Cargo.toml.
    Write-Host "-> cargo build -p switch-app -p switch-stub"
    cargo build --release --manifest-path $manifest -p switch-app -p switch-stub
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build -p switch-app -p switch-stub вернул $LASTEXITCODE"
    }

    Write-Host "-> cargo build -p switch-ui"
    cargo build --release --manifest-path $manifest -p switch-ui
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build -p switch-ui вернул $LASTEXITCODE"
    }
}

$binaries = @("switch.exe", "switch-ui.exe", "stub.exe")
foreach ($name in $binaries) {
    $path = Join-Path -Path $releaseDir -ChildPath $name
    if (-not (Test-Path -Path $path)) {
        throw "Нет $path — собери без -SkipCompile."
    }
}

if (Test-Path -Path $stageDir) {
    Remove-Item -Path $stageDir -Recurse -Force
}
$null = New-Item -Path $stageDir -ItemType Directory -Force
foreach ($name in $binaries) {
    Copy-Item -Path (Join-Path -Path $releaseDir -ChildPath $name) -Destination $stageDir
}

# --init кладёт конфиг рядом с exe (crates/core/src/config.rs), то есть в стаджинг, и печатает путь
# в stdout. Запуск через Start-Process -Wait, а не через `&`: switch.exe собирается GUI-подсистемой
# (crates/app/src/main.rs:6), и PowerShell такое дитя не дожидается — скрипт ушёл бы дальше раньше,
# чем файл записан, а закрытый канал stdout оборвал бы процесс на панике печати.
$stageExe = Join-Path -Path $stageDir -ChildPath "switch.exe"
Write-Host "-> switch.exe --init (config.json значениями по умолчанию)"
$init = Start-Process -FilePath $stageExe -ArgumentList "--init" -WorkingDirectory $stageDir -NoNewWindow -Wait -PassThru
if ($init.ExitCode -ne 0) {
    throw "switch.exe --init вернул $($init.ExitCode)"
}
$stageConfig = Join-Path -Path $stageDir -ChildPath "config.json"
if (-not (Test-Path -Path $stageConfig)) {
    throw "--init не создал $stageConfig"
}

$wix = Get-Command -Name "wix" -ErrorAction SilentlyContinue
if ($null -eq $wix) {
    throw "wix не в PATH — нужен dotnet-инструмент: dotnet tool install --global wix"
}

$msiPath = Join-Path -Path $OutDir -ChildPath "qexSwitcher-$Version-win-x64.msi"
$source = Join-Path -Path $PSScriptRoot -ChildPath "product.wxs"
Write-Host "-> wix build"
wix build $source -arch x64 -culture ru-RU -ext WixToolset.UI.wixext -d "Version=$Version" -d "Stage=$stageDir" -d "RepoRoot=$repoRoot" -out $msiPath
if ($LASTEXITCODE -ne 0) {
    throw "wix build вернул $LASTEXITCODE"
}

Write-Host "готово:"
Write-Host ("  {0,9} Б  {1}" -f (Get-Item -Path $msiPath).Length, (Split-Path -Path $msiPath -Leaf))
foreach ($file in Get-ChildItem -Path $stageDir) {
    Write-Host ("  {0,9} Б  {1}" -f $file.Length, $file.Name)
}
