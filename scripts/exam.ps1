# 上岗考试：逐题准备考场 → 让 opencode 做题 → 判分。结果追加到 ..\logs\exam\results.jsonl
# （隐藏集：-Set hidden，结果追加到 ..\logs\exam\results-hidden.jsonl，两套结果分开记）
# 用法（在仓库根目录）：
#   scripts\exam.ps1 -Check                                        只检查每道题的前提，不调用 AI
#   scripts\exam.ps1 -Model deepseek/deepseek-flash                全部题目各 1 次
#   scripts\exam.ps1 -Model ... -Case x.delete_must -Runs 3         一道题跑 3 次
#   scripts\exam.ps1 -Model ... -Set hidden                         只跑隐藏集（结果进 results-hidden.jsonl）
#
# 每次运行都用独立的 opencode 服务（--standalone）：MCP 服务随这次运行启动和退出，
# 不会有上一题的后台会话串到下一题。clip 没连上（一次调用都没有）记为 NO_CLIP，自动重试，不计成绩
param([string]$Model = "", [string]$Case = "", [int]$Runs = 1, [int]$Retries = 2, [switch]$Check, [string]$Set = "cases")

[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8
$root = Split-Path -Parent $PSScriptRoot
$base = Split-Path -Parent $root
$ws = Join-Path $base "exam_ws"
$proj = Join-Path $ws "project"
$logs = Join-Path $base "logs\exam"
New-Item -ItemType Directory -Force -Path $logs | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $ws "bin") | Out-Null
Set-Location $root

if (-not $Model -and -not $Check) {
    Write-Host "请用 -Model 指定模型（provider/model），或用 -Check 只检查题目前提"
    exit 1
}

function Stop-Clip {
    Get-Process clip -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 300
}

# 找能直接启动的 opencode：npm 装的会同时有 opencode.ps1 和 opencode.cmd，Process.Start 不能跑 .ps1
function Resolve-Opencode {
    $apps = @(Get-Command opencode -CommandType Application -All -ErrorAction SilentlyContinue |
        Where-Object { $_.Source -match '\.(exe|cmd|bat)$' })
    $exe = $apps | Where-Object { $_.Source -match '\.exe$' } | Select-Object -First 1
    if ($exe) { return $exe.Source }
    if ($apps.Count -gt 0) { return $apps[0].Source }
    $any = Get-Command opencode -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($any -and $any.Source -match '\.ps1$') {
        $sib = [System.IO.Path]::ChangeExtension($any.Source, ".cmd")
        if (Test-Path $sib) { return $sib }
    }
    throw "找不到能直接启动的 opencode（.exe 或 .cmd）。Get-Command opencode 的结果：$($any.Source)"
}

# 直接起进程、按 UTF-8 读输出、原样写文件：避免 PowerShell 5.1 的 > 把 UTF-8 当 GBK 解码再存成 UTF-16
function Invoke-Opencode([string]$prompt, [string]$outFile, [string]$errFile) {
    $cmd = Resolve-Opencode
    $argLine = "run --standalone --archived --model `"$Model`" --format json `"$($prompt.Replace('"', '\"'))`""
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    if ($cmd -match '\.(cmd|bat)$') {
        $psi.FileName = $env:ComSpec
        $psi.Arguments = "/d /c `"`"$cmd`" $argLine`""
    } else {
        $psi.FileName = $cmd
        $psi.Arguments = $argLine
    }
    $psi.WorkingDirectory = $ws
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.StandardOutputEncoding = [System.Text.Encoding]::UTF8
    $psi.StandardErrorEncoding = [System.Text.Encoding]::UTF8
    $p = [System.Diagnostics.Process]::Start($psi)
    if (-not $p) { throw "Process.Start 返回空：$($psi.FileName)" }
    $errTask = $p.StandardError.ReadToEndAsync()
    $out = $p.StandardOutput.ReadToEnd()
    $p.WaitForExit()
    $utf8 = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($outFile, $out, $utf8)
    [System.IO.File]::WriteAllText($errFile, $errTask.Result, $utf8)
    return $p.ExitCode
}

Stop-Clip
cargo build -q -p clip
if ($LASTEXITCODE -ne 0) { Write-Host "编译失败"; exit 1 }
$clip = Join-Path $ws "bin\clip.exe"
try {
    Copy-Item -Force (Join-Path $root "target\debug\clip.exe") $clip -ErrorAction Stop
} catch {
    Write-Host "复制 clip.exe 失败（可能 opencode 还开着，正在用它）：$_"
    exit 1
}

if ($Case) { $cases = @($Case) } else { $cases = @(& $clip exam list --set $Set --ids) }
$stamp = Get-Date -Format "yyyyMMdd-HHmmss"
# 两套结果分开记：公开集进 results.jsonl，隐藏集进 results-hidden.jsonl（判分 JSON 里也有 "set" 字段，行行自带题集）
if ($Set -eq "hidden") { $results = Join-Path $logs "results-hidden.jsonl" } else { $results = Join-Path $logs "results.jsonl" }
$summary = @()

foreach ($c in $cases) {
    for ($i = 1; $i -le $Runs; $i++) {
        for ($try = 0; $try -le $Retries; $try++) {
            $tag = "$stamp-$c-$i"
            if ($try -gt 0) { $tag = "$tag-retry$try" }
            Stop-Clip
            $prep = & $clip exam prepare --set $Set --case $c $proj 2>&1 | Out-String
            if ($LASTEXITCODE -ne 0) {
                Write-Host "PREP_FAIL  $c`n$prep"
                $summary += "PREP_FAIL     $c"
                break
            }
            if ($Check) {
                Write-Host $prep.Trim()
                $summary += "READY         $c"
                break
            }
            $prompt = (& $clip exam prompt --set $Set --case $c) -join "`n"
            Write-Host "开考 $tag：$prompt"
            try {
                $code = Invoke-Opencode $prompt (Join-Path $logs "$tag.run.jsonl") (Join-Path $logs "$tag.stderr.txt")
            } catch {
                Write-Host "启动 opencode 失败：$_"
                exit 1
            }
            Stop-Clip
            $hist = Join-Path $proj "history"
            if (Test-Path $hist) { Copy-Item -Recurse -Force $hist (Join-Path $logs "$tag.history") }
            # 协议层错误（模型名写错、鉴权失败等）：opencode 没真的开始做题，重试没用，直接停
            $protoErr = Get-Content (Join-Path $logs "$tag.run.jsonl") -ErrorAction SilentlyContinue |
                Where-Object { $_ -match '"type"\s*:\s*"error"' } | Select-Object -First 1
            if ($protoErr) {
                Write-Host "ERROR         $c（opencode 报协议层错误，不是 clip 的问题，不重试）`n$protoErr"
                $summary += "ERROR         $c"
                exit 1
            }
            if (-not (Test-Path (Join-Path $hist "calls.jsonl"))) {
                Write-Host "NO_CLIP       $c（clip 没连上，opencode 退出码 $code）"
                if ($try -lt $Retries) { continue }
                $summary += "NO_CLIP       $c"
                break
            }
            $grade = (& $clip exam grade --set $Set --case $c --model $Model --json $proj | Out-String).Trim()
            Add-Content -Encoding utf8 -Path $results -Value $grade
            try {
                $r = $grade | ConvertFrom-Json
                $line = "{0,-13} {1,-24} {2} 次调用" -f $r.result, $c, $r.calls
            } catch {
                $line = "GRADE_ERR     $c  $grade"
            }
            Write-Host $line
            $summary += $line
            & $clip exam grade --set $Set --case $c $proj | Out-File -Encoding utf8 (Join-Path $logs "$tag.grade.txt")
            break
        }
    }
}

$summary | Out-File -Encoding utf8 (Join-Path $logs "$stamp.summary.txt")
Write-Host "`n===== 汇总（$stamp）"
$summary | ForEach-Object { Write-Host $_ }

# 上岗认定（决策 34）：按这个模型累计的全部判分结果算
if (-not $Check) {
    Write-Host "`n===== 上岗认定"
    & $clip exam certify --model $Model $results
}
