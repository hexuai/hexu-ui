param(
    [string]$UserClasses = 'Software\Classes\',
    [string]$MachineClasses = 'Software\Classes\',
    [string]$Choices = 'Software\Microsoft\Windows\Shell\Associations\UrlAssociations\'
)

$ErrorActionPreference = 'Stop'
$command = '"' + $env:HEXU_UI_APP + '" "%1"'
$user = [Microsoft.Win32.Registry]::CurrentUser
$machine = [Microsoft.Win32.Registry]::LocalMachine

function Test-ForeignProtocol($root, $name, $command) {
    $key = $root.OpenSubKey($name)
    if ($null -eq $key) { return $false }
    try {
        $open = $key.OpenSubKey('shell\open\command')
        if ($null -eq $open) { return $key.GetValueNames() -contains 'URL Protocol' }
        try {
            $current = $open.GetValue('', $null, 'DoNotExpandEnvironmentNames')
            # The marker stores the command hexu-ui last wrote so upgrades can move the executable.
            return !$current -or ($current -ne $command -and $current -ne $key.GetValue('hexuCommand'))
        } finally { $open.Dispose() }
    } finally { $key.Dispose() }
}

foreach ($scheme in 'hexu', 'paseo') {
    $name = $UserClasses + $scheme
    if ($scheme -ne 'hexu') {
        $choice = $user.OpenSubKey("$Choices$scheme\UserChoice")
        if ($null -ne $choice) {
            try { if ($choice.GetValue('ProgId') -ne $scheme) { continue } }
            finally { $choice.Dispose() }
        }
        if ((Test-ForeignProtocol $user $name $command) -or
            (Test-ForeignProtocol $machine ($MachineClasses + $scheme) $command)) { continue }
    }

    $key = $user.CreateSubKey($name)
    try {
        $key.SetValue('', 'URL:hexu')
        $key.SetValue('URL Protocol', '')
        $open = $key.CreateSubKey('shell\open\command')
        try { $open.SetValue('', $command) }
        finally { $open.Dispose() }
        $key.SetValue('hexuCommand', $command)
    } finally { $key.Dispose() }
}
