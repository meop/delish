# delish runs this after the profile. OSC 133: A and B around the prompt, D with the last command's code before it, C
# as a line read is handed over to run. The read is wrapped at the first prompt, when PSReadLine is surely loaded. A
# failed command's code is $LASTEXITCODE when a program set it while the command ran, else 1
$global:__delishPrompt = $function:prompt
$global:__delishRan = $false
$global:__delishCode = $null
$global:__delishReadLine = $null

function global:prompt {
  $ok = $global:?
  $code = $global:LASTEXITCODE
  $marks = ''
  if ($global:__delishRan) {
    $c = if ($ok) { 0 } elseif ($code -and $code -ne $global:__delishCode) { $code } else { 1 }
    $marks = "`e]133;D;$c`a"
    $global:__delishRan = $false
  }
  if (-not $global:__delishReadLine -and (Test-Path Function:\PSConsoleHostReadLine)) {
    $global:__delishReadLine = $function:PSConsoleHostReadLine
    function global:PSConsoleHostReadLine {
      $line = & $global:__delishReadLine
      $global:__delishRan = $true
      $global:__delishCode = $global:LASTEXITCODE
      [Console]::Write("`e]133;C`a")
      $line
    }
  }
  # the profile's prompt sees $? as the command left it
  if (-not $ok) {
    Write-Error 'failed' -ErrorAction Ignore
  }
  $shown = & $global:__delishPrompt
  "$marks`e]133;A`a$shown`e]133;B`a"
}
