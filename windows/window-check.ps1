# Fails unless exactly one hexu-ui runs from the program $Program and has a window, and keeps
# running. Saves the screen as $Picture, then ends that hexu-ui.
param([Parameter(Mandatory)][string]$Program, [Parameter(Mandatory)][string]$Picture)
$ErrorActionPreference = 'Stop'

$path = (Resolve-Path $Program).Path
$running = @(Get-Process | Where-Object { $_.Path -eq $path })
if ($running.Count -ne 1) { throw "$($running.Count) processes run $path" }
$deadline = (Get-Date).AddSeconds(20)
while ($running[0].MainWindowHandle -eq 0) {
    if ($running[0].HasExited) { throw 'hexu-ui ended' }
    if ((Get-Date) -gt $deadline) { throw 'hexu-ui has no window' }
    Start-Sleep -Milliseconds 200
    $running[0].Refresh()
}
"$($running[0].MainWindowTitle): process $($running[0].Id)"

Add-Type -AssemblyName System.Drawing, System.Windows.Forms
$screen = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$bitmap = [System.Drawing.Bitmap]::new($screen.Width, $screen.Height)
[System.Drawing.Graphics]::FromImage($bitmap).CopyFromScreen($screen.Location, [System.Drawing.Point]::Empty, $screen.Size)
$bitmap.Save($Picture)
# One that takes itself for outdated restarts every few seconds.
if ($running[0].WaitForExit(10000)) { throw 'hexu-ui ended or restarted' }
Stop-Process -Id $running[0].Id
