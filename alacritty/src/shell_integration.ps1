# Alacritty's PowerShell integration, executed after the user's profile.
#
# This is passed on the command line, so it must not contain any double quotes.

$global:__AlacrittyPrompt = $function:prompt
$global:__AlacrittyReadLine = $function:PSConsoleHostReadLine

# Use the current directory as title while the shell is idle.
function global:prompt {
    # The original prompt must run first, since it could depend on `$?`.
    & $global:__AlacrittyPrompt

    $path = $PWD.ProviderPath
    if ($path -eq $HOME) {
        $path = '~'
    } elseif ($path.StartsWith($HOME + '\', [StringComparison]::OrdinalIgnoreCase)) {
        $path = '~' + $path.Substring($HOME.Length)
    }
    $Host.UI.RawUI.WindowTitle = $path
}

# Without PSReadLine there is no way to intercept commands before their execution.
if ($global:__AlacrittyReadLine) {
    function global:PSConsoleHostReadLine {
        # The original function must run first, since it could depend on `$?`.
        $line = & $global:__AlacrittyReadLine

        # Use the running command as title.
        $title = ([string]$line -replace '[\s\p{Cc}]+', ' ').Trim()
        if ($title) {
            $Host.UI.RawUI.WindowTitle = $title.Substring(0, [Math]::Min($title.Length, 256))
        }

        # Windows PowerShell's `cd` does nothing without arguments, so go to the home directory
        # like every other shell, unless the user has replaced `cd`.
        $cd = Get-Alias -Name cd -ErrorAction Ignore
        if ($title -eq 'cd' -and $cd.Definition -eq 'Set-Location') {
            'Set-Location -LiteralPath $HOME'
        } else {
            $line
        }
    }
}
