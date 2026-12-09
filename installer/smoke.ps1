# Смоук собранного MSI: читает таблицы пакета и сверяет их с тем, что задано в installer\product.wxs.
#
#   installer\smoke.ps1                                            # пакет версии из Cargo.toml
#   installer\smoke.ps1 -Msi target\msi\qexSwitcher-0.3.3-win-x64.msi -Version 0.3.3
#
# Ничего не устанавливает и не запускает: установка сразу поднимает слушатель хоткеев и трэй, а smoke
# гоняется в CI и локально между сборками, где чужое состояние только помешало бы. Поэтому проверяется
# содержимое таблиц, а не поведение установщика.
#
# Сравнения сделаны по замерам таблиц собранного пакета, а не по имени действия WiX: состав
# CustomAction, условия и номера шагов InstallExecuteSequence, версия и UpgradeCode из Property.

[CmdletBinding()]
param(
    # Путь к msi; по умолчанию — qexSwitcher-<версия>-win-x64.msi в target\msi.
    [string]$Msi = "",
    # Версия пакета; по умолчанию — [workspace.package] version из Cargo.toml, чтобы msi, exe и тег
    # не разъезались (то же правило, что в installer\build.ps1).
    [string]$Version = ""
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Path $PSScriptRoot -Parent

if ([string]::IsNullOrWhiteSpace($Version)) {
    $found = Select-String -Path (Join-Path -Path $repoRoot -ChildPath "Cargo.toml") -Pattern '^version\s*=\s*"([^"]+)"' |
        Select-Object -First 1
    if ($null -eq $found) {
        throw "В Cargo.toml не нашлась строка version"
    }
    $Version = $found.Matches[0].Groups[1].Value
}

if ([string]::IsNullOrWhiteSpace($Msi)) {
    $Msi = Join-Path -Path $repoRoot -ChildPath "target\msi\qexSwitcher-$Version-win-x64.msi"
}
if (-not (Test-Path -LiteralPath $Msi)) {
    throw "Нет пакета $Msi"
}
$Msi = (Resolve-Path -LiteralPath $Msi).Path

$failures = @()
function Assert {
    param([bool]$Condition, [string]$What)
    if ($Condition) {
        Write-Host "  ок     $What"
    } else {
        $script:failures += $What
        Write-Host "  ПРОВАЛ $What"
    }
}

# Запрос к отсутствующей таблице COM отвергает молча-для-человека («OpenView,Sql»); в отчёте это
# должно выглядеть как непройденная проверка, а не как падение скрипта посреди списка.
$queryErrors = @()

$installer = New-Object -ComObject WindowsInstaller.Installer
$db = $installer.OpenDatabase($Msi, 0)

# Поля MSI-записей достаются только по номеру (FieldCount у COM-объекта пустой), поэтому список
# столбцов передаётся явно и в том же порядке, что и в SELECT. Строки идут в конвейер по одной.
function Get-Rows {
    param([string]$Sql, [string[]]$Columns)
    try {
        $view = $db.OpenView($Sql)
        # Возврат Execute() попадает в конвейер функции как null и портит список строк — гасим.
        $null = $view.Execute()
    } catch {
        $script:queryErrors += "$Sql -> $($_.Exception.Message)"
        return
    }
    while ($true) {
        $rec = $view.Fetch()
        if ($null -eq $rec) { break }
        $row = [ordered]@{}
        for ($i = 0; $i -lt $Columns.Count; $i++) {
            try {
                $row[$Columns[$i]] = [string]$rec.StringData($i + 1)
            } catch {
                $row[$Columns[$i]] = ""
            }
        }
        [pscustomobject]$row
    }
    $null = $view.Close()
}

Write-Host "smoke $(Split-Path -Path $Msi -Leaf), версия $Version"

$properties = @(Get-Rows 'SELECT `Property`, `Value` FROM `Property`' @("Property", "Value"))
function Get-Property {
    param([string]$Name)
    $hit = $properties | Where-Object { $_.Property -eq $Name } | Select-Object -First 1
    if ($null -eq $hit) { return "" }
    return $hit.Value
}

$productName = Get-Property "ProductName"
$productVersion = Get-Property "ProductVersion"
$upgradeCode = Get-Property "UpgradeCode"

Assert ($productName -eq "qexSwitcher") "ProductName = qexSwitcher (получено '$productName')"
Assert ($productVersion -eq $Version) "ProductVersion совпадает с Cargo.toml (получено '$productVersion')"
Assert (-not [string]::IsNullOrWhiteSpace($upgradeCode)) "Property.UpgradeCode задан"

$upgradeRows = @(Get-Rows 'SELECT `UpgradeCode`, `VersionMax` FROM `Upgrade`' @("UpgradeCode", "VersionMax"))
$upgradeHit = $upgradeRows | Where-Object { $_.UpgradeCode -eq $upgradeCode } | Select-Object -First 1
Assert ($null -ne $upgradeHit) "В таблице Upgrade есть строка с тем же UpgradeCode, что и в Property"
if ($null -ne $upgradeHit) {
    Assert ($upgradeHit.VersionMax -eq $Version) "Upgrade.VersionMax совпадает с версией пакета (получено '$($upgradeHit.VersionMax)')"
}

$actions = @(Get-Rows 'SELECT `Action`, `Target`, `Source` FROM `CustomAction`' @("Action", "Target", "Source"))
$expected = @(
    @{ Action = "AutostartOff"; Target = "--autostart off-mine" },
    @{ Action = "StopListener"; Target = "--stop-listener" },
    @{ Action = "StartApp"; Target = "--start-listener" }
)
Assert ($actions.Count -eq $expected.Count) "CustomAction содержит ровно $($expected.Count) действия (получено $($actions.Count))"
foreach ($want in $expected) {
    $hit = $actions | Where-Object { $_.Action -eq $want.Action } | Select-Object -First 1
    Assert ($null -ne $hit) "Есть действие $($want.Action)"
    if ($null -eq $hit) { continue }
    Assert ($hit.Target -eq $want.Target) "$($want.Action).Target = '$($want.Target)' (получено '$($hit.Target)')"
    Assert ($hit.Source -eq "SwitchExe") "$($want.Action) ссылается на компонент SwitchExe (получено '$($hit.Source)')"
}

$sequence = @{}
foreach ($row in @(Get-Rows 'SELECT `Action`, `Condition`, `Sequence` FROM `InstallExecuteSequence`' @("Action", "Condition", "Sequence"))) {
    $sequence[$row.Action] = $row
}

function Get-Step {
    param([string]$Action)
    if (-not $sequence.ContainsKey($Action)) { return $null }
    return $sequence[$Action]
}

$installValidate = Get-Step "InstallValidate"
$removeFiles = Get-Step "RemoveFiles"
$installFinalize = Get-Step "InstallFinalize"
foreach ($step in @($installValidate, $removeFiles, $installFinalize)) {
    if ($null -eq $step) { throw "В InstallExecuteSequence нет стандартного действия" }
}

$stop = Get-Step "StopListener"
Assert ($null -ne $stop) "Есть StopListener в InstallExecuteSequence"
if ($null -ne $stop) {
    Assert ($stop.Condition -eq "NOT UPGRADINGPRODUCTCODE") "StopListener гасится при обновлении (условие '$($stop.Condition)')"
    Assert ([int]$stop.Sequence -lt [int]$installValidate.Sequence) "StopListener идёт до InstallValidate ($($stop.Sequence) < $($installValidate.Sequence))"
}

$off = Get-Step "AutostartOff"
Assert ($null -ne $off) "Есть AutostartOff в InstallExecuteSequence"
if ($null -ne $off) {
    Assert ($off.Condition -eq "REMOVE AND NOT UPGRADINGPRODUCTCODE") "AutostartOff снимает автозапуск только при удалении (условие '$($off.Condition)')"
    Assert ([int]$off.Sequence -lt [int]$removeFiles.Sequence) "AutostartOff идёт до RemoveFiles ($($off.Sequence) < $($removeFiles.Sequence))"
}

$start = Get-Step "StartApp"
Assert ($null -ne $start) "Есть StartApp в InstallExecuteSequence"
if ($null -ne $start) {
    Assert ($start.Condition -eq "NOT REMOVE") "StartApp не запускается при удалении (условие '$($start.Condition)')"
    Assert ([int]$start.Sequence -gt [int]$installFinalize.Sequence) "StartApp идёт после InstallFinalize ($($start.Sequence) > $($installFinalize.Sequence))"
}

Assert ($sequence.ContainsKey("RemoveExistingProducts")) "Есть RemoveExistingProducts (MajorUpgrade Schedule=afterInstallExecute)"

$components = @(Get-Rows 'SELECT `Component` FROM `Component`' @("Component"))
$names = @($components | ForEach-Object { $_.Component })
foreach ($want in @("Application", "Config", "Shortcut")) {
    Assert ($names -contains $want) "В пакете есть компонент $want"
}

Assert (@(Get-Rows 'SELECT `DiskId` FROM `Media`' @("DiskId")).Count -eq 1) "Пакет укладывается в один кабинет"

foreach ($err in $queryErrors) {
    Assert $false "Запрос к таблице отвергнут: $err"
}

if ($failures.Count -gt 0) {
    Write-Host ""
    Write-Host "smoke провален, проверок не пройдено: $($failures.Count)"
    exit 1
}

Write-Host ""
Write-Host "smoke прошёл"
exit 0
