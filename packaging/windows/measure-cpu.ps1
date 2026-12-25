# Run in Windows PowerShell as a regular user. Close the window or use Ctrl+C
# to stop early. Samples stay on this PC and contain no network or profile data.
param(
    [ValidateRange(1, 1440)] [int] $Minutes = 480,
    [string] $OutputDirectory = [Environment]::GetFolderPath('DesktopDirectory')
)

$ErrorActionPreference = 'Stop'
$cores = [Environment]::ProcessorCount
$file = Join-Path $OutputDirectory ("DUORAY-CPU-{0:yyyyMMdd-HHmmss-fff}.csv" -f (Get-Date))
'LocalTime,LogicalCPUs,Process,PID,CPUPercent' | Out-File $file -Encoding ascii -NoClobber
Write-Host "Saving CPU samples every 2 seconds for up to $Minutes minutes."
Write-Host $file
Write-Host 'Press Ctrl+C to stop. CPU is a percentage of the whole machine.'

# The service runs as LocalSystem. Get-Process can return a blank CPU field
# for it. The performance provider also exposes counters to ordinary users.
$filter = "Name='_Total' OR Name='Idle' OR Name LIKE 'duoray%'"
$previous = @{}
$until = (Get-Date).AddMinutes($Minutes)
while ((Get-Date) -lt $until) {
    try {
        $rows = Get-CimInstance Win32_PerfRawData_PerfProc_Process -Filter $filter
    } catch {
        Write-Warning $_.Exception.Message
        $previous = @{}
        Start-Sleep -Seconds 5
        continue
    }
    $current = @{}
    foreach ($row in $rows) {
        if ($row.Name -eq '_Total' -or $row.Name -eq 'Idle') {
            $current[$row.Name] = $row.PercentProcessorTime
        } elseif ($row.Name -match '^(duoray(?:-helper|-xray)?)(?:#\d+)?$') {
            # ElapsedTime in the raw class is the process start counter.
            $key = "$($Matches[1]),$($row.IDProcess),$($row.ElapsedTime)"
            $current[$key] = $row.PercentProcessorTime
        }
    }
    if (!$current.ContainsKey('_Total') -or !$current.ContainsKey('Idle')) {
        throw 'Windows process performance counters are unavailable.'
    }
    $total = [double]$current._Total - $previous._Total
    if ($previous.Count -and $total -gt 0) {
        $time = Get-Date -Format 'yyyy-MM-dd HH:mm:ss.fff'
        $lines = foreach ($key in $current.Keys) {
            if ($key -eq '_Total' -or !$previous.ContainsKey($key)) { continue }
            $delta = [double]$current[$key] - $previous[$key]
            if ($delta -lt 0) { continue }
            $percent = [Math]::Min(100.0, 100.0 * $delta / $total)
            if ($key -eq 'Idle') {
                $percent = 100.0 - $percent
                $label = 'AllProcesses,'
            } else {
                $label = $key.Substring(0, $key.LastIndexOf(','))
            }
            $value = $percent.ToString('0.00', [Globalization.CultureInfo]::InvariantCulture)
            "$time,$cores,$label,$value"
        }
        if ($lines) { Add-Content -LiteralPath $file -Value $lines -Encoding ascii }
    }
    $previous = $current
    Start-Sleep -Seconds 2
}
